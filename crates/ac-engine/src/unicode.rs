//! Invisible and confusable Unicode (plan §9.1 UnicodeGuard, §10 #6 #7), shared by the
//! floor guard and the sanitizer.
//!
//! - **tag characters** (U+E0000–U+E007F) spell hidden ASCII instructions that models read
//!   and people don't see;
//! - **zero-width** characters split or hide words;
//! - **bidi controls** reorder what is displayed;
//! - other **control** characters (except tab, CR and LF).

use unicode_normalization::UnicodeNormalization as _;

/// A class of invisible character.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Invisible {
    /// U+E0000–U+E007F.
    Tag,
    /// Zero-width and other blank-rendering characters.
    ZeroWidth,
    /// Bidirectional formatting controls.
    Bidi,
    /// C0/C1 controls other than tab, CR and LF.
    Control,
}

/// One invisible character found in a string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// The character.
    pub ch: char,
    /// Its class.
    pub kind: Invisible,
    /// Its position, in characters.
    pub at: usize,
}

impl Hit {
    /// `U+200B` style.
    pub fn code(&self) -> String {
        format!("U+{:04X}", u32::from(self.ch))
    }
}

/// The class of `c`, when it is invisible.
pub fn classify(c: char) -> Option<Invisible> {
    match c {
        '\u{E0000}'..='\u{E007F}' => Some(Invisible::Tag),
        '\u{200B}'..='\u{200D}'
        | '\u{2060}'..='\u{2064}'
        | '\u{FEFF}'
        | '\u{180E}'
        | '\u{034F}'
        | '\u{115F}'
        | '\u{1160}'
        | '\u{3164}'
        | '\u{FFA0}'
        | '\u{00AD}' => Some(Invisible::ZeroWidth),
        '\u{202A}'..='\u{202E}'
        | '\u{2066}'..='\u{2069}'
        | '\u{200E}'
        | '\u{200F}'
        | '\u{061C}' => Some(Invisible::Bidi),
        '\t' | '\n' | '\r' => None,
        c if c.is_control() => Some(Invisible::Control),
        _ => None,
    }
}

/// `text` with every invisible character spelled out as `<U+XXXX>`, for showing to people
/// (policy scaffold comments, diffs).
pub fn reveal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if classify(c).is_some() {
            out.push_str(&format!("<U+{:04X}>", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    out
}

/// `text` without its invisible characters, and what was removed.
pub fn strip_invisible(text: &str) -> (String, Vec<Hit>) {
    let mut hits = Vec::new();
    let mut out = String::with_capacity(text.len());
    for (at, ch) in text.chars().enumerate() {
        match classify(ch) {
            Some(kind) => hits.push(Hit { ch, kind, at }),
            None => out.push(ch),
        }
    }
    (out, hits)
}

/// Whether `text` contains any invisible character (no allocation).
pub fn has_invisible(text: &str) -> bool {
    text.chars().any(|c| classify(c).is_some())
}

/// The UTS #39 confusable skeleton of `text`, after NFKC and lowercasing, so `ѕend_email`
/// (Cyrillic `ѕ`) and `Send_Email` both collide with `send_email`.
pub fn skeleton(text: &str) -> String {
    let folded: String = text.nfkc().flat_map(char::to_lowercase).collect();
    unicode_security::confusable_detection::skeleton(&folded).collect()
}

/// Whether `name` is a valid MCP tool name: `^[A-Za-z0-9_.-]{1,128}$`.
pub fn is_valid_tool_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes() {
        assert_eq!(classify('\u{E0041}'), Some(Invisible::Tag));
        assert_eq!(classify('\u{200B}'), Some(Invisible::ZeroWidth));
        assert_eq!(classify('\u{202E}'), Some(Invisible::Bidi));
        assert_eq!(classify('\u{0007}'), Some(Invisible::Control));
        assert_eq!(classify('\n'), None);
        assert_eq!(classify('é'), None);
    }

    #[test]
    fn strip_reports_positions() {
        let (clean, hits) = strip_invisible("a\u{200B}b\u{E0041}");
        assert_eq!(clean, "ab");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].at, 1);
        assert_eq!(hits[1].code(), "U+E0041");
    }

    #[test]
    fn skeletons_collide() {
        assert_eq!(skeleton("\u{0455}end_email"), skeleton("send_email"));
        assert_eq!(skeleton("Send_Email"), skeleton("send_email"));
        assert_ne!(skeleton("send_mail"), skeleton("send_email"));
    }

    #[test]
    fn tool_names() {
        assert!(is_valid_tool_name("fs.read_file-2"));
        assert!(!is_valid_tool_name(""));
        assert!(!is_valid_tool_name("read file"));
        assert!(!is_valid_tool_name("\u{0455}end"));
        assert!(!is_valid_tool_name(&"a".repeat(129)));
    }
}
