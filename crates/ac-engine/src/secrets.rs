//! Secret patterns shared by the store redactor and (later) the sanitizer
//! (plan §9.5, §9.6).

use std::{ops::Range, sync::OnceLock};

use regex::{Regex, RegexSet};

/// `(kind, pattern)`, most specific first: `anthropic_key` must win over `openai_key`.
pub const PATTERNS: &[(&str, &str)] = &[
    ("aws_access_key", r"AKIA[0-9A-Z]{16}"),
    ("github_token", r"gh[pousr]_[A-Za-z0-9]{36,}"),
    ("github_token", r"github_pat_[A-Za-z0-9_]{22,}"),
    ("slack_token", r"xox[abprs]-[A-Za-z0-9-]{10,}"),
    ("anthropic_key", r"sk-ant-[A-Za-z0-9_-]{20,}"),
    ("openai_key", r"sk-[A-Za-z0-9_-]{20,}"),
    ("private_key", r"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
    ("jwt", r"eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+"),
];

struct Compiled {
    set: RegexSet,
    each: Vec<Regex>,
}

fn compiled() -> Option<&'static Compiled> {
    static COMPILED: OnceLock<Option<Compiled>> = OnceLock::new();
    COMPILED
        .get_or_init(|| {
            let set = RegexSet::new(PATTERNS.iter().map(|(_, p)| *p)).ok()?;
            let each = PATTERNS
                .iter()
                .map(|(_, p)| Regex::new(p))
                .collect::<Result<_, _>>()
                .ok()?;
            Some(Compiled { set, each })
        })
        .as_ref()
}

/// Every secret in `text`, as `(kind, byte range)`, sorted by start, non-overlapping
/// (the earlier, then the longer, match wins).
pub fn find(text: &str) -> Vec<(&'static str, Range<usize>)> {
    let Some(compiled) = compiled() else {
        return Vec::new();
    };
    let mut hits: Vec<(&'static str, Range<usize>)> = Vec::new();
    for index in compiled.set.matches(text) {
        let (Some((kind, _)), Some(regex)) = (PATTERNS.get(index), compiled.each.get(index)) else {
            continue;
        };
        hits.extend(regex.find_iter(text).map(|m| (*kind, m.range())));
    }
    hits.sort_by(|a, b| a.1.start.cmp(&b.1.start).then(b.1.end.cmp(&a.1.end)));
    let mut out: Vec<(&'static str, Range<usize>)> = Vec::new();
    for hit in hits {
        if out.last().is_none_or(|last| hit.1.start >= last.1.end) {
            out.push(hit);
        }
    }
    out
}

/// `text` with every secret replaced by `[REDACTED:<kind>]`; `None` when there was none.
pub fn redact(text: &str) -> Option<String> {
    let hits = find(text);
    if hits.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (kind, range) in hits {
        out.push_str(text.get(at..range.start).unwrap_or_default());
        out.push_str("[REDACTED:");
        out.push_str(kind);
        out.push(']');
        at = range.end;
    }
    out.push_str(text.get(at..).unwrap_or_default());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_each_kind() {
        let samples = [
            ("aws_access_key", "AKIAIOSFODNN7EXAMPLE"),
            ("github_token", "ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
            (
                "github_token",
                "github_pat_11ABCDEFG0123456789_abcdefghijklmn",
            ),
            ("slack_token", "xoxb-1234567890-abcdef"),
            ("anthropic_key", "sk-ant-api03-abcdefghijklmnopqrstuv"),
            ("openai_key", "sk-proj-abcdefghijklmnopqrstuv"),
            ("private_key", "-----BEGIN RSA PRIVATE KEY-----"),
            ("jwt", "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl"),
        ];
        for (kind, secret) in samples {
            let text = format!("prefix {secret} suffix");
            let hits = find(&text);
            assert_eq!(hits.len(), 1, "{kind}: {hits:?}");
            assert_eq!(hits[0].0, kind);
            assert_eq!(&text[hits[0].1.clone()], secret);
            assert_eq!(
                redact(&text).unwrap(),
                format!("prefix [REDACTED:{kind}] suffix")
            );
        }
        assert_eq!(redact("nothing secret here, sk-short"), None);
    }
}
