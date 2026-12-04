//! Protocol versions and eras.

use std::{fmt, sync::Arc};

/// An MCP protocol version string.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ProtocolVersion {
    /// `2024-11-05`
    V2024_11_05,
    /// `2025-03-26` (the only version that allowed JSON-RPC batches)
    V2025_03_26,
    /// `2025-06-18`
    V2025_06_18,
    /// `2025-11-25`
    V2025_11_25,
    /// `2026-07-28` (the stateless modern era)
    V2026_07_28,
    /// Any other string, kept verbatim.
    Unknown(Arc<str>),
}

/// The first modern version; later dates are modern too.
const FIRST_MODERN: &str = "2026-07-28";

impl ProtocolVersion {
    /// Maps a version string to its variant; unknown strings become `Unknown`.
    pub fn parse(text: &str) -> Self {
        match text {
            "2024-11-05" => Self::V2024_11_05,
            "2025-03-26" => Self::V2025_03_26,
            "2025-06-18" => Self::V2025_06_18,
            "2025-11-25" => Self::V2025_11_25,
            "2026-07-28" => Self::V2026_07_28,
            other => Self::Unknown(Arc::from(other)),
        }
    }

    /// The version string.
    pub fn as_str(&self) -> &str {
        match self {
            Self::V2024_11_05 => "2024-11-05",
            Self::V2025_03_26 => "2025-03-26",
            Self::V2025_06_18 => "2025-06-18",
            Self::V2025_11_25 => "2025-11-25",
            Self::V2026_07_28 => "2026-07-28",
            Self::Unknown(text) => text,
        }
    }

    /// True for 2026-07-28, or for an unknown `YYYY-MM-DD` date on or after it.
    pub fn is_modern(&self) -> bool {
        match self {
            Self::V2026_07_28 => true,
            Self::Unknown(text) => is_date(text) && &**text >= FIRST_MODERN,
            _ => false,
        }
    }

    /// True for the known versions.
    pub fn is_known(&self) -> bool {
        !matches!(self, Self::Unknown(_))
    }
}

/// `YYYY-MM-DD` with ASCII digits (no calendar validation needed for ordering).
fn is_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 10
        && bytes.iter().enumerate().all(|(i, b)| match i {
            4 | 7 => *b == b'-',
            _ => b.is_ascii_digit(),
        })
}

impl fmt::Display for ProtocolVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The protocol era of one connection (plan §8.2).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Era {
    /// Nothing observed yet.
    #[default]
    Unknown,
    /// The host sent `server/discover`; waiting for the outcome.
    Probing,
    /// `initialize`-based, with the negotiated version.
    Legacy(ProtocolVersion),
    /// Stateless 2026-07-28 or later.
    Modern(ProtocolVersion),
}

impl Era {
    /// The negotiated version, once known.
    pub fn version(&self) -> Option<&ProtocolVersion> {
        match self {
            Self::Legacy(version) | Self::Modern(version) => Some(version),
            Self::Unknown | Self::Probing => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parse_known() {
        for (text, version) in [
            ("2024-11-05", ProtocolVersion::V2024_11_05),
            ("2025-03-26", ProtocolVersion::V2025_03_26),
            ("2025-06-18", ProtocolVersion::V2025_06_18),
            ("2025-11-25", ProtocolVersion::V2025_11_25),
            ("2026-07-28", ProtocolVersion::V2026_07_28),
        ] {
            let parsed = ProtocolVersion::parse(text);
            assert_eq!(parsed, version);
            assert_eq!(parsed.as_str(), text);
            assert!(parsed.is_known());
        }
        assert!(ProtocolVersion::V2026_07_28.is_modern());
        assert!(!ProtocolVersion::V2025_11_25.is_modern());
        assert_eq!(
            ProtocolVersion::parse("draft"),
            ProtocolVersion::Unknown(Arc::from("draft"))
        );
    }

    #[test]
    fn version_unknown_modern_by_date() {
        assert!(ProtocolVersion::parse("2026-07-29").is_modern());
        assert!(ProtocolVersion::parse("2027-01-01").is_modern());
        assert!(!ProtocolVersion::parse("2026-07-27").is_modern());
        assert!(!ProtocolVersion::parse("2025-12-31").is_modern());
        for not_a_date in [
            "draft",
            "2027-1-01",
            "2027/01/01",
            "20270101",
            "2027-01-01x",
            "",
        ] {
            assert!(
                !ProtocolVersion::parse(not_a_date).is_modern(),
                "{not_a_date}"
            );
        }
    }

    #[test]
    fn era_version() {
        assert_eq!(Era::default(), Era::Unknown);
        assert_eq!(Era::Probing.version(), None);
        assert_eq!(
            Era::Legacy(ProtocolVersion::V2025_06_18).version(),
            Some(&ProtocolVersion::V2025_06_18)
        );
    }
}
