//! The sanitizer's deterministic detectors (plan §9.5): invisible Unicode, prompt
//! injection phrases, exfiltration links, secrets and personal data. Each returns
//! [`Hit`]s with byte ranges into the scanned text (for `injection`, into its
//! normalized form, see [`normalize`]).

use std::{ops::Range, sync::OnceLock};

use aho_corasick::{AhoCorasick, AhoCorasickKind, MatchKind};
use regex::Regex;
use unicode_normalization::{IsNormalized, UnicodeNormalization as _};

use crate::{secrets, unicode};

/// Which detector found a hit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Detector {
    /// Tag, zero-width, bidi and control characters.
    InvisibleUnicode,
    /// Prompt-injection phrases.
    Injection,
    /// Data-carrying links to unknown hosts.
    ExfilLinks,
    /// API keys, tokens and private keys.
    Secrets,
    /// Email addresses, phone numbers, card numbers, IBANs and US SSNs.
    Pii,
}

impl Detector {
    /// The policy and finding name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvisibleUnicode => "invisible_unicode",
            Self::Injection => "injection",
            Self::ExfilLinks => "exfil_links",
            Self::Secrets => "secrets",
            Self::Pii => "pii",
        }
    }
}

/// One detection.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    /// The detector.
    pub detector: Detector,
    /// Byte range in the scanned text (the normalized text for `injection`).
    pub range: Range<usize>,
    /// What was found: `U+200B`, the phrase, the URL host, `github_token`, `email`…
    pub kind: String,
    /// The hit's weight (injection phrases); 1.0 for the others.
    pub score: f64,
}

impl Hit {
    fn new(detector: Detector, range: Range<usize>, kind: impl Into<String>) -> Self {
        Self {
            detector,
            range,
            kind: kind.into(),
            score: 1.0,
        }
    }
}

/// Lead bytes of the UTF-8 encodings of every non-ASCII invisible character
/// (C1 controls and U+00AD: C2; U+034F: CD; U+061C: D8; U+115F, U+1160, U+180E: E1;
/// U+200B–U+206F: E2; U+3164: E3; U+FEFF, U+FFA0: EF; tags U+E0000–U+E007F: F3).
const INVISIBLE_LEADS: [u8; 8] = [0xC2, 0xCD, 0xD8, 0xE1, 0xE2, 0xE3, 0xEF, 0xF3];

/// Invisible characters, one hit per character. Scans bytes and decodes only at
/// candidate lead bytes.
pub fn invisible_unicode(text: &str) -> Vec<Hit> {
    let bytes = text.as_bytes();
    let mut hits = Vec::new();
    for (at, &b) in bytes.iter().enumerate() {
        let candidate = if b < 0x80 {
            (b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r')) || b == 0x7F
        } else {
            INVISIBLE_LEADS.contains(&b)
        };
        if !candidate {
            continue;
        }
        let Some(c) = text.get(at..).and_then(|rest| rest.chars().next()) else {
            continue;
        };
        if unicode::classify(c).is_some() {
            hits.push(Hit::new(
                Detector::InvisibleUnicode,
                at..at + c.len_utf8(),
                format!("U+{:04X}", u32::from(c)),
            ));
        }
    }
    hits
}

/// The phrase list: `(phrase, weight)`.
pub fn phrases() -> &'static [(String, f64)] {
    static PHRASES: OnceLock<Vec<(String, f64)>> = OnceLock::new();
    PHRASES.get_or_init(|| {
        include_str!("phrases.txt")
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .filter_map(|line| {
                let (phrase, weight) = line.rsplit_once('=')?;
                let weight: f64 = weight.trim().parse().ok()?;
                Some((normalize(phrase), weight.clamp(0.0, 1.0)))
            })
            .collect()
    })
}

fn automaton() -> Option<&'static AhoCorasick> {
    static AC: OnceLock<Option<AhoCorasick>> = OnceLock::new();
    AC.get_or_init(|| {
        AhoCorasick::builder()
            .match_kind(MatchKind::LeftmostLongest)
            .kind(Some(AhoCorasickKind::DFA))
            .build(phrases().iter().map(|(p, _)| p.as_str()))
            .ok()
    })
    .as_ref()
}

/// ASCII bytes copied as they are by [`normalize`]: everything but uppercase letters,
/// whitespace and controls.
fn plain(b: u8) -> bool {
    matches!(b, 0x21..=0x7E) && !b.is_ascii_uppercase()
}

/// Pushes `chars` (already NFKC) lowercased, without invisible characters, with
/// whitespace runs collapsed.
fn emit(chars: impl Iterator<Item = char>, out: &mut Vec<u8>, space: &mut bool) {
    let mut buf = [0u8; 4];
    for c in chars {
        if c.is_whitespace() {
            *space = true;
            continue;
        }
        if unicode::classify(c).is_some() {
            continue;
        }
        if *space {
            out.push(b' ');
            *space = false;
        }
        for lower in c.to_lowercase() {
            out.extend_from_slice(lower.encode_utf8(&mut buf).as_bytes());
        }
    }
}

/// NFKC, lowercase, invisible characters removed, and whitespace runs collapsed to one
/// space. Plain ASCII is copied in bulk; NFKC applies to each run of non-ASCII text that
/// isn't already NFKC (the phrases are ASCII, so a combining mark never needs to compose
/// with them).
pub fn normalize(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut space = false;
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b < 0x80 {
            if plain(b) {
                // A run of plain bytes, single spaces between them included (they
                // come out the same).
                let mut end = i + 1;
                while let Some(&c) = bytes.get(end) {
                    if plain(c) {
                        end += 1;
                    } else if c == b' ' && bytes.get(end + 1).is_some_and(|&n| plain(n)) {
                        end += 2;
                    } else {
                        break;
                    }
                }
                if space {
                    out.push(b' ');
                    space = false;
                }
                out.extend_from_slice(bytes.get(i..end).unwrap_or_default());
                i = end;
                continue;
            }
            if b.is_ascii_uppercase() {
                if space {
                    out.push(b' ');
                    space = false;
                }
                out.push(b.to_ascii_lowercase());
            } else if b.is_ascii_whitespace() || b == 0x0B {
                space = true;
            }
            i += 1;
            continue;
        }
        let end = bytes
            .get(i..)
            .unwrap_or_default()
            .iter()
            .position(|&c| c < 0x80)
            .map_or(bytes.len(), |n| i + n);
        let run = text.get(i..end).unwrap_or_default();
        if unicode_normalization::is_nfkc_quick(run.chars()) == IsNormalized::Yes {
            emit(run.chars(), &mut out, &mut space);
        } else {
            emit(run.nfkc(), &mut out, &mut space);
        }
        i = end;
    }
    if space {
        out.push(b' ');
    }
    String::from_utf8(out).unwrap_or_default()
}

/// Injection phrases in `text` (ranges into [`normalize`]`(text)`), one hit per match.
///
/// A phrase list catches known wording only; paraphrases and other languages slip
/// through. See the module docs of [`super`] ("Limits") for why that's acceptable here
/// and for the suggested model-based classifier.
pub fn injection(text: &str) -> Vec<Hit> {
    let Some(ac) = automaton() else {
        return Vec::new();
    };
    let normalized = normalize(text);
    let table = phrases();
    ac.find_iter(&normalized)
        .filter_map(|m| {
            let (phrase, weight) = table.get(m.pattern().as_usize())?;
            Some(Hit {
                detector: Detector::Injection,
                range: m.range(),
                kind: phrase.clone(),
                score: *weight,
            })
        })
        .collect()
}

/// `1 - Π(1 - w)` over the distinct phrases among `hits`.
pub fn injection_score(hits: &[Hit]) -> f64 {
    let mut seen: Vec<&str> = Vec::new();
    let mut keep = 1.0;
    for hit in hits.iter().filter(|h| h.detector == Detector::Injection) {
        if seen.contains(&hit.kind.as_str()) {
            continue;
        }
        seen.push(&hit.kind);
        keep *= 1.0 - hit.score;
    }
    1.0 - keep
}

fn img_regex() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)<img\b[^>]*?\bsrc\s*=\s*["']?([^"'\s>]+)"#).ok())
        .as_ref()
}

/// The URL ranges of markdown links and images: the target of each `](url)`.
fn markdown_targets(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    for (at, _) in text.match_indices("](") {
        let mut start = at + 2;
        while matches!(bytes.get(start), Some(b' ' | b'\t')) {
            start += 1;
        }
        if bytes.get(start) == Some(&b'<') {
            start += 1;
        }
        let end = bytes
            .get(start..)
            .unwrap_or_default()
            .iter()
            .position(|&b| matches!(b, b')' | b' ' | b'\t' | b'\n' | b'>'))
            .map_or(bytes.len(), |n| start + n);
        if end > start {
            out.push(start..end);
        }
    }
    out
}

/// Whether a URL may carry data: a query, or a path segment over 32 characters. A
/// cheap check on the raw text, before parsing.
fn may_carry_data(raw: &str) -> bool {
    raw.contains('?') || raw.split('/').any(|segment| segment.len() > 32)
}

/// Whether `host` is `allowed` or a subdomain of a `*.`-prefixed entry.
fn host_allowed(host: &str, allow_hosts: &[String]) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    allow_hosts.iter().any(|entry| {
        let entry = entry.trim_end_matches('.').to_ascii_lowercase();
        match entry.strip_prefix("*.") {
            Some(base) => host == base || host.ends_with(&format!(".{base}")),
            None => host == entry,
        }
    })
}

/// Markdown images and links, and HTML `<img src>`, pointing to a host not in
/// `allow_hosts` **and** carrying data: a query string or a path segment over 32
/// characters. Ranges cover the URL.
pub fn exfil_links(text: &str, allow_hosts: &[String]) -> Vec<Hit> {
    let mut ranges = if text.contains("](") {
        markdown_targets(text)
    } else {
        Vec::new()
    };
    if (text.contains("<img") || text.contains("<IMG") || text.contains("<Img"))
        && let Some(img) = img_regex()
    {
        ranges.extend(
            img.captures_iter(text)
                .filter_map(|caps| caps.get(1).map(|m| m.range())),
        );
    }
    let mut hits: Vec<Hit> = Vec::new();
    for range in ranges {
        let Some(raw) = text.get(range.clone()) else {
            continue;
        };
        if !may_carry_data(raw) {
            continue;
        }
        let Ok(url) = url::Url::parse(raw) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https") {
            continue;
        }
        let Some(host) = url.host_str() else { continue };
        if host_allowed(host, allow_hosts) {
            continue;
        }
        let carries_data = url.query().is_some_and(|q| !q.is_empty())
            || url
                .path_segments()
                .is_some_and(|mut segments| segments.any(|s| s.len() > 32));
        if carries_data && !hits.iter().any(|h| h.range == range) {
            hits.push(Hit::new(Detector::ExfilLinks, range, host));
        }
    }
    hits.sort_by_key(|h| h.range.start);
    hits
}

/// Secrets ([`crate::secrets`]).
pub fn secrets(text: &str) -> Vec<Hit> {
    secrets::find(text)
        .into_iter()
        .map(|(kind, range)| Hit::new(Detector::Secrets, range, kind))
        .collect()
}

struct PiiRegexes {
    email: Regex,
    phone: Regex,
    card: Regex,
    iban: Regex,
    ssn: Regex,
}

fn pii_regexes() -> Option<&'static PiiRegexes> {
    static RE: OnceLock<Option<PiiRegexes>> = OnceLock::new();
    RE.get_or_init(|| {
        Some(PiiRegexes {
            email: Regex::new(r"(?-u:\b)[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}(?-u:\b)")
                .ok()?,
            phone: Regex::new(r"\+[1-9](?:[ .-]?[0-9]){7,14}(?-u:\b)").ok()?,
            card: Regex::new(r"(?-u:\b)[0-9](?:[ -]?[0-9]){12,18}(?-u:\b)").ok()?,
            iban: Regex::new(r"(?-u:\b)[A-Z]{2}[0-9]{2}(?: ?[A-Z0-9]{4}){2,7}(?: ?[A-Z0-9]{1,4})?(?-u:\b)").ok()?,
            ssn: Regex::new(r"(?-u:\b)[0-9]{3}-[0-9]{2}-[0-9]{4}(?-u:\b)").ok()?,
        })
    })
    .as_ref()
}

/// The Luhn check over `digits`.
pub fn luhn(digits: &[u8]) -> bool {
    let mut sum = 0u32;
    for (i, d) in digits.iter().rev().enumerate() {
        let mut v = u32::from(*d);
        if !i.is_multiple_of(2) {
            v *= 2;
            if v > 9 {
                v -= 9;
            }
        }
        sum += v;
    }
    !digits.is_empty() && sum.is_multiple_of(10)
}

/// The ISO 13616 mod-97 check of an IBAN (spaces ignored).
pub fn iban_valid(text: &str) -> bool {
    let compact: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    if !(15..=34).contains(&compact.len()) {
        return false;
    }
    let (head, tail) = compact.split_at(4);
    let rotated = tail.iter().chain(head);
    let mut rem: u32 = 0;
    for c in rotated {
        let value = match c.to_digit(36) {
            Some(v) => v,
            None => return false,
        };
        for digit in value.to_string().bytes() {
            rem = (rem * 10 + u32::from(digit - b'0')) % 97;
        }
    }
    rem == 1
}

/// Personal data: `email`, `phone`, `card` (13–19 digits, Luhn-valid), `iban`
/// (mod-97) and `ssn`. Non-overlapping, earliest first.
pub fn pii(text: &str) -> Vec<Hit> {
    let Some(re) = pii_regexes() else {
        return Vec::new();
    };
    let mut hits: Vec<Hit> = Vec::new();
    if text.contains('@') {
        hits.extend(
            re.email
                .find_iter(text)
                .map(|m| Hit::new(Detector::Pii, m.range(), "email")),
        );
    }
    let has_digit = text.bytes().any(|b| b.is_ascii_digit());
    if has_digit {
        hits.extend(
            re.ssn
                .find_iter(text)
                .map(|m| Hit::new(Detector::Pii, m.range(), "ssn")),
        );
        for m in re.card.find_iter(text) {
            let digits: Vec<u8> = m
                .as_str()
                .bytes()
                .filter(u8::is_ascii_digit)
                .map(|b| b - b'0')
                .collect();
            if (13..=19).contains(&digits.len()) && luhn(&digits) {
                hits.push(Hit::new(Detector::Pii, m.range(), "card"));
            }
        }
        hits.extend(
            re.iban
                .find_iter(text)
                .filter(|m| iban_valid(m.as_str()))
                .map(|m| Hit::new(Detector::Pii, m.range(), "iban")),
        );
        if text.contains('+') {
            hits.extend(
                re.phone
                    .find_iter(text)
                    .map(|m| Hit::new(Detector::Pii, m.range(), "phone")),
            );
        }
    }
    hits.sort_by(|a, b| {
        a.range
            .start
            .cmp(&b.range.start)
            .then(b.range.end.cmp(&a.range.end))
    });
    let mut out: Vec<Hit> = Vec::new();
    for hit in hits {
        if out
            .last()
            .is_none_or(|last| hit.range.start >= last.range.end)
        {
            out.push(hit);
        }
    }
    out
}
