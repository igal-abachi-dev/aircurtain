//! Lexical path normalization for path allowlists (plan §9.1 EgressGuard, §10 #15),
//! Windows-aware.
//!
//! [`normalize`] turns a path argument into one canonical spelling (or rejects it) without
//! touching the file system; [`path_within`] matches it against allowlist globs.
//! [`resolve_symlinks`] optionally follows links for local servers. Caveat (TOCTOU): the
//! file system can change between this check and the server's open, so a link created in
//! between is not seen; lexical checks are the guarantee, link resolution narrows the gap.

use std::path::Path;

use globset::{GlobBuilder, GlobSetBuilder};

/// Which path rules apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathStyle {
    /// Drive letters, `\` separators, reserved device names, case-insensitive.
    Windows,
    /// `/` only, case-sensitive.
    Posix,
}

impl PathStyle {
    /// The style of the platform this runs on.
    pub fn native() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else {
            Self::Posix
        }
    }
}

/// A normalized path: `/` separators, no `.` or `..` components, no empty components.
/// Absolute paths start with `/` (Posix, or a rooted Windows path) or `X:/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NormPath {
    text: String,
    style: PathStyle,
}

impl NormPath {
    /// The normalized text.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The style it was normalized with.
    pub fn style(&self) -> PathStyle {
        self.style
    }

    /// Whether it is absolute (rooted, or with a drive).
    pub fn is_absolute(&self) -> bool {
        self.text.starts_with('/') || has_drive(&self.text)
    }
}

/// Why a path was refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PathReject {
    /// Nothing left.
    #[error("the path is empty")]
    Empty,
    /// A NUL byte.
    #[error("the path contains a NUL character")]
    Nul,
    /// A `%` escape still present after one round of decoding (double encoding).
    #[error("the path is percent-encoded more than once")]
    StillEncoded,
    /// `\\server\share` or `//server/share`.
    #[error("UNC paths are not allowed")]
    Unc,
    /// `\\?\` or `\\.\`.
    #[error("device paths are not allowed")]
    Device,
    /// `C:foo`: relative to the drive's current directory.
    #[error("drive-relative paths are not allowed")]
    DriveRelative,
    /// A `:` past the drive (`file.txt:stream`, `::$DATA`).
    #[error("alternate data streams are not allowed")]
    AltStream,
    /// `CON`, `NUL.txt`, `COM1`, ...
    #[error("{0:?} is a reserved device name")]
    ReservedName(String),
    /// `..` past the start.
    #[error("the path goes above its root")]
    AboveRoot,
}

const RESERVED: [&str; 4] = ["CON", "PRN", "AUX", "NUL"];

fn has_drive(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 2
        && bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes.get(1) == Some(&b':')
}

fn hex(b: u8) -> Option<u8> {
    char::from(b)
        .to_digit(16)
        .and_then(|d| u8::try_from(d).ok())
}

/// Decodes `%2e`, `%2f` and `%5c` once; any other `%XX` left (including ones these
/// decodings produced) is a rejection.
fn decode_once(input: &str) -> Result<String, PathReject> {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(at) = rest.find('%') {
        out.push_str(rest.get(..at).unwrap_or_default());
        let tail = rest.get(at..).unwrap_or_default();
        let decoded = match tail.get(1..3).map(str::to_ascii_lowercase).as_deref() {
            Some("2e") => Some('.'),
            Some("2f") => Some('/'),
            Some("5c") => Some('\\'),
            _ => None,
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = tail.get(3..).unwrap_or_default();
            }
            None => {
                out.push('%');
                rest = tail.get(1..).unwrap_or_default();
            }
        }
    }
    out.push_str(rest);
    let still = out
        .as_bytes()
        .windows(3)
        .any(|w| matches!(w, [b'%', a, b] if hex(*a).is_some() && hex(*b).is_some()));
    if still {
        return Err(PathReject::StillEncoded);
    }
    Ok(out)
}

fn reserved(component: &str) -> bool {
    let stem = component
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        return true;
    }
    let (Some(prefix), Some(digit)) = (stem.get(..3), stem.get(3..)) else {
        return false;
    };
    matches!(prefix, "COM" | "LPT")
        && digit.len() == 1
        && digit.bytes().all(|b| (b'1'..=b'9').contains(&b))
}

/// Normalizes `input` under `style`.
pub fn normalize(input: &str, style: PathStyle) -> Result<NormPath, PathReject> {
    if input.contains('\0') {
        return Err(PathReject::Nul);
    }
    let decoded = decode_once(input)?;
    let windows = style == PathStyle::Windows;
    let text = if windows {
        if decoded.starts_with("\\\\?\\")
            || decoded.starts_with("\\\\.\\")
            || decoded.starts_with("//?/")
            || decoded.starts_with("//./")
        {
            return Err(PathReject::Device);
        }
        decoded.replace('\\', "/")
    } else {
        decoded
    };
    if text.starts_with("//") {
        return Err(PathReject::Unc);
    }
    let (prefix, body) = if windows && has_drive(&text) {
        let after = text.get(2..).unwrap_or_default();
        if !after.starts_with('/') {
            return Err(PathReject::DriveRelative);
        }
        let drive = text.get(..1).unwrap_or_default().to_ascii_uppercase();
        (format!("{drive}:/"), after)
    } else if text.starts_with('/') {
        ("/".to_owned(), text.as_str())
    } else {
        (String::new(), text.as_str())
    };
    if windows && body.contains(':') {
        return Err(PathReject::AltStream);
    }
    let mut parts: Vec<&str> = Vec::new();
    for component in body.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err(PathReject::AboveRoot);
                }
            }
            name => {
                if windows && reserved(name) {
                    return Err(PathReject::ReservedName(name.to_owned()));
                }
                parts.push(name);
            }
        }
    }
    if prefix.is_empty() && parts.is_empty() {
        return Err(PathReject::Empty);
    }
    Ok(NormPath {
        text: format!("{prefix}{}", parts.join("/")),
        style,
    })
}

/// Whether `path` is inside one of `roots`: globs (`C:/work/**`, `/srv/*/data`) or plain
/// directories (matched with everything under them). Roots are spelled like paths (`\`
/// is a separator on Windows); matching is case-insensitive on Windows. An invalid
/// pattern matches nothing.
pub fn path_within(path: &NormPath, roots: &[&str]) -> bool {
    let windows = path.style == PathStyle::Windows;
    let mut set = GlobSetBuilder::new();
    for root in roots {
        let root = if windows {
            root.replace('\\', "/")
        } else {
            (*root).to_owned()
        };
        let mut patterns = vec![root.clone()];
        if !root.contains(['*', '?', '[', '{']) {
            patterns.push(format!("{}/**", root.trim_end_matches('/')));
        }
        for pattern in patterns {
            match GlobBuilder::new(&pattern)
                .case_insensitive(windows)
                .literal_separator(true)
                .build()
            {
                Ok(glob) => {
                    set.add(glob);
                }
                Err(_) => return false,
            }
        }
    }
    set.build().is_ok_and(|set| set.is_match(path.as_str()))
}

/// The path with symbolic links resolved, when it exists (for local servers), normalized
/// again; `None` when it doesn't exist. See the module's TOCTOU caveat.
pub fn resolve_symlinks(path: &NormPath) -> Option<Result<NormPath, PathReject>> {
    let real = dunce::canonicalize(Path::new(path.as_str())).ok()?;
    Some(normalize(&real.to_string_lossy(), path.style))
}
