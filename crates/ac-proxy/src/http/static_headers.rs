//! Static upstream headers (`--header "Name: value"`, plan §4.5, §9.6).
//!
//! `${env:NAME}` in a value is expanded once at startup; a missing variable refuses the
//! start (exit code 2) with a message naming the **variable**, never the value. Values
//! are secrets: they are marked sensitive, never printed (`Debug` redacts them), and
//! their header names are handed to the store's Redactor.

use std::fmt;

use reqwest::header::{HeaderName, HeaderValue};

/// Why a `--header` was refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum StaticHeaderError {
    /// Not `Name: value`.
    #[error("--header #{index}: expected \"Name: value\"")]
    Syntax {
        /// 1-based position among the `--header` flags.
        index: usize,
    },
    /// The name isn't an HTTP token.
    #[error("--header {name:?}: invalid header name")]
    InvalidName {
        /// The name as given.
        name: String,
    },
    /// The expanded value has characters a header can't carry.
    #[error("--header {name}: the value contains characters a header can't carry")]
    InvalidValue {
        /// The header name.
        name: String,
    },
    /// `${env:VAR}` names an unset variable.
    #[error("--header {name}: environment variable {var} is not set")]
    MissingEnv {
        /// The header name.
        name: String,
        /// The variable.
        var: String,
    },
    /// `${env:` without a closing `}`.
    #[error("--header {name}: unterminated ${{env:…}}")]
    Unterminated {
        /// The header name.
        name: String,
    },
}

impl StaticHeaderError {
    /// The process exit code for a refused start (usage error).
    pub const EXIT_CODE: u8 = 2;
}

/// Parsed static headers.
#[derive(Clone, Default)]
pub struct StaticHeaders {
    pairs: Vec<(HeaderName, HeaderValue)>,
}

impl fmt::Debug for StaticHeaders {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(
                self.pairs
                    .iter()
                    .map(|(name, _)| (name.as_str(), "<redacted>")),
            )
            .finish()
    }
}

impl StaticHeaders {
    /// Parses every `--header` value, expanding `${env:NAME}` with `env`.
    pub fn parse(
        raw: &[String],
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, StaticHeaderError> {
        let mut pairs = Vec::with_capacity(raw.len());
        for (index, item) in raw.iter().enumerate() {
            let (name, value) = item
                .split_once(':')
                .ok_or(StaticHeaderError::Syntax { index: index + 1 })?;
            let name = name.trim();
            let header = HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
                StaticHeaderError::InvalidName {
                    name: name.to_owned(),
                }
            })?;
            let expanded = expand(header.as_str(), value.trim(), &env)?;
            let mut value =
                HeaderValue::from_str(&expanded).map_err(|_| StaticHeaderError::InvalidValue {
                    name: header.to_string(),
                })?;
            value.set_sensitive(true);
            pairs.push((header, value));
        }
        Ok(Self { pairs })
    }

    /// Parses with the process environment.
    pub fn from_env(raw: &[String]) -> Result<Self, StaticHeaderError> {
        Self::parse(raw, |var| std::env::var(var).ok())
    }

    /// The header names, for the store's Redactor.
    pub fn names(&self) -> Vec<String> {
        self.pairs.iter().map(|(n, _)| n.to_string()).collect()
    }

    /// The pairs, for [`super::HttpUpConfig::headers`].
    pub fn into_pairs(self) -> Vec<(HeaderName, HeaderValue)> {
        self.pairs
    }

    /// True when there are none.
    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }
}

/// Expands every `${env:VAR}` in `value`.
fn expand(
    name: &str,
    value: &str,
    env: &impl Fn(&str) -> Option<String>,
) -> Result<String, StaticHeaderError> {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find("${env:") {
        out.push_str(rest.get(..start).unwrap_or_default());
        let after = rest.get(start + "${env:".len()..).unwrap_or_default();
        let end = after
            .find('}')
            .ok_or_else(|| StaticHeaderError::Unterminated {
                name: name.to_owned(),
            })?;
        let var = after.get(..end).unwrap_or_default();
        let resolved = env(var).ok_or_else(|| StaticHeaderError::MissingEnv {
            name: name.to_owned(),
            var: var.to_owned(),
        })?;
        out.push_str(&resolved);
        rest = after.get(end + 1..).unwrap_or_default();
    }
    out.push_str(rest);
    Ok(out)
}
