//! Redaction before persistence (plan §9.6, §10 #26).
//!
//! Applied to the **stored** `raw` and `final` copies only; the frames that are forwarded
//! are never touched.

use ac_engine::secrets;
use serde_json::Value;

/// The replacement for a redacted header or key (the approval broker maps it back when
/// an approver edits a held call).
pub const REDACTED: &str = ac_engine::approvals::REDACTED;

/// Headers that are always redacted.
pub const SECRET_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    "x-api-key",
];

/// Secret words: a key containing one of these as a whole word is redacted.
const SECRET_WORDS: &[&str] = &[
    "pass",
    "password",
    "passwd",
    "secret",
    "token",
    "authorization",
    "apikey",
    "privatekey",
    "accesskey",
    "clientsecret",
];

/// Splits `aPIKey`, `api_key`, `X-API-KEY`, `accessToken` into lowercase words.
fn words(key: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in key.split(|c: char| !c.is_ascii_alphanumeric()) {
        let chars: Vec<char> = part.chars().collect();
        let mut word = String::new();
        for (i, c) in chars.iter().enumerate() {
            let prev = i.checked_sub(1).and_then(|p| chars.get(p));
            let next = chars.get(i + 1);
            let boundary = c.is_ascii_uppercase()
                && prev.is_some_and(|p| {
                    p.is_ascii_lowercase()
                        || p.is_ascii_digit()
                        || (p.is_ascii_uppercase() && next.is_some_and(char::is_ascii_lowercase))
                });
            if boundary && !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
            word.push(c.to_ascii_lowercase());
        }
        if !word.is_empty() {
            out.push(word);
        }
    }
    out
}

/// Whether a JSON key names a secret.
///
/// This is the word-based form of the backlog's
/// `(?i)(pass(word)?|secret|token|api[_-]?key|authorization|private[_-]?key|access[_-]?key|client[_-]?secret)`:
/// the same words must appear as **whole words** (camelCase, snake_case and kebab-case are
/// split), so `apiKey`, `X-API-KEY`, `client_secret` and `accessToken` match while
/// `tokenizer`, `maxTokens` and `passthrough` don't. `progressToken` (an MCP protocol
/// field) is exempt.
pub fn is_secret_key(key: &str) -> bool {
    let words = words(key);
    if words == ["progress", "token"] {
        return false;
    }
    let single = words.iter().any(|w| SECRET_WORDS.contains(&w.as_str()));
    let pair = words
        .windows(2)
        .any(|pair| SECRET_WORDS.contains(&pair.concat().as_str()));
    single || pair
}

/// Redacts headers, JSON keys and secret-looking values.
#[derive(Clone, Debug, Default)]
pub struct Redactor {
    extra_headers: Vec<String>,
}

impl Redactor {
    /// A redactor that also blanks these header names (static `--header`s, secret
    /// `Mcp-Param-*` names). Compared case-insensitively.
    pub fn new(extra_headers: impl IntoIterator<Item = String>) -> Self {
        Self {
            extra_headers: extra_headers
                .into_iter()
                .map(|h| h.to_ascii_lowercase())
                .collect(),
        }
    }

    fn is_secret_header(&self, name: &str) -> bool {
        let lower = name.to_ascii_lowercase();
        SECRET_HEADERS.contains(&lower.as_str()) || self.extra_headers.contains(&lower)
    }

    /// Blanks secret headers in place.
    pub fn redact_headers(&self, headers: &mut http::HeaderMap) {
        let names: Vec<http::HeaderName> = headers
            .keys()
            .filter(|name| self.is_secret_header(name.as_str()))
            .cloned()
            .collect();
        for name in names {
            headers.insert(name, http::HeaderValue::from_static(REDACTED));
        }
    }

    /// Redacts a JSON value in place: secret keys get `"[REDACTED]"`, secrets inside
    /// strings become `[REDACTED:<kind>]`. Returns true when anything changed.
    pub fn redact_value(&self, value: &mut Value) -> bool {
        match value {
            Value::Object(map) => {
                let mut changed = false;
                for (key, child) in map.iter_mut() {
                    if is_secret_key(key) && !child.is_null() && child.as_str() != Some(REDACTED) {
                        *child = Value::from(REDACTED);
                        changed = true;
                    } else {
                        changed |= self.redact_value(child);
                    }
                }
                changed
            }
            Value::Array(items) => items
                .iter_mut()
                .fold(false, |changed, item| self.redact_value(item) | changed),
            Value::String(text) => match secrets::redact(text) {
                Some(clean) => {
                    *text = clean;
                    true
                }
                None => false,
            },
            _ => false,
        }
    }

    /// Redacts a stored payload. JSON is redacted structurally (and re-serialized only if
    /// something changed); anything else gets the text patterns only.
    pub fn redact_bytes(&self, bytes: &[u8]) -> Vec<u8> {
        if let Ok(mut value) = serde_json::from_slice::<Value>(bytes) {
            if self.redact_value(&mut value) {
                return serde_json::to_vec(&value).unwrap_or_else(|_| bytes.to_vec());
            }
            return bytes.to_vec();
        }
        let text = String::from_utf8_lossy(bytes);
        match secrets::redact(&text) {
            Some(clean) => clean.into_bytes(),
            None => bytes.to_vec(),
        }
    }
}
