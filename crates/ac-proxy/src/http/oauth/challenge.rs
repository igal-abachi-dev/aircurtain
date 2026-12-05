//! `WWW-Authenticate: Bearer …` challenges (RFC 6750 §3, RFC 9728 §5.1).
//!
//! A server that wants a token answers 401 with a Bearer challenge; its
//! `resource_metadata` parameter points at the protected-resource metadata and `scope`
//! names what to ask for. A 403 with `error="insufficient_scope"` asks for more scope
//! (step-up authorization).

/// What a Bearer challenge asks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Challenge {
    /// The protected-resource metadata URL (RFC 9728).
    pub resource_metadata: Option<String>,
    /// The scopes the server wants, space-separated.
    pub scope: Option<String>,
    /// The OAuth error code (`invalid_token`, `insufficient_scope`, …).
    pub error: Option<String>,
}

impl Challenge {
    /// The Bearer challenge in one `WWW-Authenticate` value, if it has one.
    pub fn parse(header: &str) -> Option<Self> {
        let start = find_scheme(header, "bearer")?;
        let after = header.get(start + "bearer".len()..)?;
        let mut challenge = Self::default();
        for (name, value) in parse_params(after).0 {
            match name.as_str() {
                "resource_metadata" => challenge.resource_metadata = Some(value),
                "scope" => challenge.scope = Some(value),
                "error" => challenge.error = Some(value),
                _ => {}
            }
        }
        Some(challenge)
    }

    /// The first Bearer challenge among several `WWW-Authenticate` values.
    pub fn from_values<'a>(values: impl IntoIterator<Item = &'a str>) -> Option<Self> {
        values.into_iter().find_map(Self::parse)
    }

    /// Whether the server asks for more scope (a 403 step-up).
    pub fn insufficient_scope(&self) -> bool {
        self.error.as_deref() == Some("insufficient_scope")
    }
}

/// `header` with its Bearer challenge's `resource_metadata` pointing at `url` instead
/// (a proxy publishes the metadata for its own URL). Unchanged when it has none.
pub fn with_resource_metadata(header: &str, url: &str) -> String {
    let lower = header.to_ascii_lowercase();
    let Some(at) = lower.find("resource_metadata") else {
        return header.to_owned();
    };
    let Some(rest) = header.get(at + "resource_metadata".len()..) else {
        return header.to_owned();
    };
    let trimmed = rest.trim_start_matches([' ', '\t']);
    let Some(value) = trimmed.strip_prefix('=') else {
        return header.to_owned();
    };
    let value = value.trim_start_matches([' ', '\t']);
    let value_start = header.len() - value.len();
    let value_end = if let Some(quoted) = value.strip_prefix('"') {
        let mut end = value.len();
        let mut escaped = false;
        for (i, c) in quoted.char_indices() {
            match c {
                '\\' if !escaped => escaped = true,
                '"' if !escaped => {
                    end = i + 2;
                    break;
                }
                _ => escaped = false,
            }
        }
        value_start + end
    } else {
        value_start
            + value
                .find(|c: char| c == ',' || c.is_whitespace())
                .unwrap_or(value.len())
    };
    format!(
        "{}\"{}\"{}",
        header.get(..value_start).unwrap_or_default(),
        url.replace('"', "%22"),
        header.get(value_end..).unwrap_or_default()
    )
}

/// The byte offset of `scheme` (lower case) as a whole word, case-insensitively.
fn find_scheme(text: &str, scheme: &str) -> Option<usize> {
    let lower = text.to_ascii_lowercase();
    let mut from = 0;
    while let Some(found) = lower.get(from..)?.find(scheme) {
        let at = from + found;
        let before_ok = at == 0
            || lower
                .as_bytes()
                .get(at - 1)
                .is_some_and(|b| matches!(b, b' ' | b','));
        let after = lower.as_bytes().get(at + scheme.len());
        let after_ok = after.is_none_or(|b| matches!(b, b' ' | b','));
        if before_ok && after_ok {
            return Some(at);
        }
        from = at + scheme.len();
    }
    None
}

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c)
}

/// `name=value` pairs (names lower-cased) up to the next scheme; returns them and the
/// unparsed rest.
fn parse_params(mut text: &str) -> (Vec<(String, String)>, &str) {
    let mut out = Vec::new();
    loop {
        text = text.trim_start_matches([' ', ',', '\t']);
        let name_len = text.find(|c: char| !is_token_char(c)).unwrap_or(text.len());
        if name_len == 0 {
            return (out, text);
        }
        let (name, after_name) = text.split_at(name_len);
        let after_ws = after_name.trim_start_matches([' ', '\t']);
        let Some(value_text) = after_ws.strip_prefix('=') else {
            // A new scheme (or token68 data) starts here.
            return (out, text);
        };
        let value_text = value_text.trim_start_matches([' ', '\t']);
        let (value, rest) = if let Some(quoted) = value_text.strip_prefix('"') {
            let mut value = String::new();
            let mut chars = quoted.char_indices();
            let mut end = quoted.len();
            while let Some((i, c)) = chars.next() {
                match c {
                    '\\' => {
                        if let Some((_, escaped)) = chars.next() {
                            value.push(escaped);
                        }
                    }
                    '"' => {
                        end = i + 1;
                        break;
                    }
                    other => value.push(other),
                }
            }
            (value, quoted.get(end..).unwrap_or_default())
        } else {
            let len = value_text
                .find(|c: char| c == ',' || c.is_whitespace())
                .unwrap_or(value_text.len());
            let (value, rest) = value_text.split_at(len);
            (value.to_owned(), rest)
        };
        out.push((name.to_ascii_lowercase(), value));
        text = rest;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mcp_challenge() {
        let c = Challenge::parse(
            r#"Bearer realm="mcp", resource_metadata="https://mcp.example.com/.well-known/oauth-protected-resource/mcp", scope="files:read files:write""#,
        )
        .unwrap();
        assert_eq!(
            c.resource_metadata.as_deref(),
            Some("https://mcp.example.com/.well-known/oauth-protected-resource/mcp")
        );
        assert_eq!(c.scope.as_deref(), Some("files:read files:write"));
        assert!(!c.insufficient_scope());
    }

    #[test]
    fn parses_step_up_and_unquoted_values() {
        let c = Challenge::parse(r#"bearer error=insufficient_scope, scope="a b""#).unwrap();
        assert!(c.insufficient_scope());
        assert_eq!(c.scope.as_deref(), Some("a b"));
    }

    #[test]
    fn finds_bearer_after_another_scheme() {
        let c = Challenge::parse(r#"Basic realm="x", Bearer scope="s""#).unwrap();
        assert_eq!(c.scope.as_deref(), Some("s"));
        assert!(Challenge::parse(r#"Basic realm="bearer""#).is_none());
        assert_eq!(Challenge::parse("Bearer"), Some(Challenge::default()));
    }

    #[test]
    fn rewrites_resource_metadata() {
        let h = r#"Bearer realm="x", resource_metadata="https://up.example/.well-known/oauth-protected-resource/mcp", scope="a""#;
        assert_eq!(
            with_resource_metadata(
                h,
                "http://127.0.0.1:9/.well-known/oauth-protected-resource/mcp"
            ),
            r#"Bearer realm="x", resource_metadata="http://127.0.0.1:9/.well-known/oauth-protected-resource/mcp", scope="a""#
        );
        assert_eq!(
            with_resource_metadata(
                "Bearer resource_metadata=https://u/x, scope=a",
                "http://p/y"
            ),
            r#"Bearer resource_metadata="http://p/y", scope=a"#
        );
        assert_eq!(
            with_resource_metadata(r#"Bearer scope="a""#, "http://p"),
            r#"Bearer scope="a""#
        );
    }

    #[test]
    fn handles_escaped_quotes() {
        let c = Challenge::parse(r#"Bearer error="x\"y", scope="s""#).unwrap();
        assert_eq!(c.error.as_deref(), Some("x\"y"));
        assert_eq!(c.scope.as_deref(), Some("s"));
    }
}
