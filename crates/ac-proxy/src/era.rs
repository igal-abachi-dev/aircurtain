//! `EraDetector` (plan §8.2): the protocol era of one connection.

use ac_proto::{Direction, Era, Frame, Kind, Method, ProtocolVersion, meta};
use serde_json::Value;

/// The detector's internal state (finer than [`Era`]).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum EraState {
    /// Nothing observed.
    #[default]
    Unknown,
    /// `server/discover` sent; waiting for its outcome.
    Probing {
        /// The version the host asked for in `_meta`.
        requested: Option<ProtocolVersion>,
    },
    /// The probe failed; waiting for `initialize`.
    LegacyPending,
    /// `initialize` sent; waiting for its result.
    LegacyInit,
    /// Negotiated legacy.
    Legacy(ProtocolVersion),
    /// Modern.
    Modern(ProtocolVersion),
}

/// The era changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EraChange {
    /// The new era.
    pub era: Era,
    /// The version isn't one we know (dev passes it with a finding; `--locked` refuses).
    pub unknown_version: bool,
}

/// The modern "unsupported protocol version" error, which still proves a modern server.
pub const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;

/// Tracks the era of one connection.
#[derive(Clone, Debug, Default)]
pub struct EraDetector {
    state: EraState,
}

fn change(era: Era) -> Option<EraChange> {
    let unknown_version = era.version().is_some_and(|v| !v.is_known());
    Some(EraChange {
        era,
        unknown_version,
    })
}

/// The newest version both sides support: the requested one if the server lists it,
/// else the newest listed modern version not after the requested one, else the newest
/// listed one.
fn select(result: &Value, requested: Option<&ProtocolVersion>) -> ProtocolVersion {
    let mut supported: Vec<ProtocolVersion> = result
        .get("supportedVersions")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(ProtocolVersion::parse)
                .collect()
        })
        .unwrap_or_default();
    supported.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    if let Some(requested) = requested {
        if supported.contains(requested) {
            return requested.clone();
        }
        if let Some(older) = supported
            .iter()
            .rev()
            .find(|v| v.as_str() <= requested.as_str())
        {
            return older.clone();
        }
    }
    supported
        .pop()
        .or_else(|| requested.cloned())
        .unwrap_or(ProtocolVersion::V2026_07_28)
}

impl EraDetector {
    /// A detector in `Unknown`.
    pub fn new() -> Self {
        Self::default()
    }

    /// The internal state.
    pub fn state(&self) -> &EraState {
        &self.state
    }

    /// The era (intermediate states read as `Unknown` or `Probing`).
    pub fn era(&self) -> Era {
        match &self.state {
            EraState::Unknown | EraState::LegacyPending | EraState::LegacyInit => Era::Unknown,
            EraState::Probing { .. } => Era::Probing,
            EraState::Legacy(v) => Era::Legacy(v.clone()),
            EraState::Modern(v) => Era::Modern(v.clone()),
        }
    }

    /// Observes one frame. `pending_method` is the method of the request a response
    /// answers (from the mux). Returns the change when the era moved.
    pub fn observe(&mut self, frame: &Frame, pending_method: Option<&Method>) -> Option<EraChange> {
        match frame.dir() {
            Direction::HostToServer => self.observe_host(frame),
            Direction::ServerToHost => self.observe_server(frame, pending_method),
        }
    }

    fn observe_host(&mut self, frame: &Frame) -> Option<EraChange> {
        if frame.kind() != &Kind::Request {
            return None;
        }
        let method = frame.method()?;
        let requested = frame.params().and_then(meta::protocol_version);
        match (&self.state, method) {
            (EraState::Unknown, Method::ServerDiscover) => {
                self.state = EraState::Probing { requested };
                change(Era::Probing)
            }
            (
                EraState::Unknown | EraState::LegacyPending | EraState::Probing { .. },
                Method::Initialize,
            ) => {
                self.state = EraState::LegacyInit;
                None
            }
            (EraState::Unknown, _) => match requested {
                Some(version) if version.is_modern() => {
                    self.state = EraState::Modern(version.clone());
                    change(Era::Modern(version))
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn observe_server(&mut self, frame: &Frame, pending: Option<&Method>) -> Option<EraChange> {
        match (&self.state, pending) {
            (EraState::Probing { requested }, Some(Method::ServerDiscover)) => {
                let requested = requested.clone();
                match frame.kind() {
                    Kind::Response => {
                        let version =
                            select(frame.result().unwrap_or(&Value::Null), requested.as_ref());
                        self.state = EraState::Modern(version.clone());
                        change(Era::Modern(version))
                    }
                    Kind::ErrorResponse => {
                        let code = frame
                            .error()
                            .and_then(|e| e.get("code"))
                            .and_then(Value::as_i64);
                        if code == Some(UNSUPPORTED_PROTOCOL_VERSION) {
                            let version = requested.unwrap_or(ProtocolVersion::V2026_07_28);
                            self.state = EraState::Modern(version.clone());
                            change(Era::Modern(version))
                        } else {
                            self.state = EraState::LegacyPending;
                            change(Era::Unknown)
                        }
                    }
                    _ => None,
                }
            }
            (EraState::LegacyInit, Some(Method::Initialize)) if frame.kind() == &Kind::Response => {
                let version = frame
                    .result()
                    .and_then(|r| r.get("protocolVersion"))
                    .and_then(Value::as_str)
                    .map(ProtocolVersion::parse)?;
                self.state = EraState::Legacy(version.clone());
                change(Era::Legacy(version))
            }
            _ => None,
        }
    }
}
