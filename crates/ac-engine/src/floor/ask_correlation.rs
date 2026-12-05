//! MRTR integrity (plan §8.3, threat model #23): a modern retry must answer what the
//! server actually asked, for the request it actually asked about.
//!
//! - [`AskRecorder`] (`FloorPost`, `ServerResult`): for each `InputRequiredResult` the
//!   host is about to receive (after policy removed what it denies), remembers the
//!   parent request's method, target name and argument digest, the issued
//!   `inputRequests` keys and a hash of `requestState`, for 10 minutes.
//! - [`AskCorrelation`] (`FloorPre`, `ClientRequest` carrying `inputResponses` or
//!   `requestState`): finds the issued record (by `requestState` hash, or by method,
//!   name and argument digest when the server sent no state) and checks that the method,
//!   name and arguments are unchanged, that the answered keys were issued, and that
//!   `requestState` is the exact echo. Anything else is denied (`mrtr_tamper`).
//!   `requestState` itself is never modified.
//!
//! Both live in the floor, so the check holds in every policy mode. They share one
//! [`AskLedger`]; records are kept per session.

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use ac_proto::{
    AcCode, Method, ResultType,
    event::{ClientRequest, ServerResult},
};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{FrameCtx, Hook, Interceptor, Interest, Stage, Verdict, args_digest};

/// The rule for a retry that doesn't match what was issued.
pub const RULE_TAMPER: &str = "mrtr_tamper";
/// How long an issued ask can be answered.
pub const TTL: Duration = Duration::from_secs(10 * 60);
/// Records kept per ledger; the oldest go first.
pub const MAX_RECORDS: usize = 4096;

/// One `InputRequiredResult` relayed to the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssuedAsks {
    /// The session.
    pub session: Arc<str>,
    /// The parent request's method.
    pub parent_method: Method,
    /// Its target name (tool, prompt), when it has one.
    pub parent_name: Option<String>,
    /// [`args_digest`] of its params.
    pub args_digest: [u8; 32],
    /// The issued `inputRequests` keys.
    pub keys: Vec<String>,
    /// SHA-256 of `requestState`, when the server sent one.
    pub request_state: Option<[u8; 32]>,
    /// When the record lapses.
    pub expires: Instant,
}

/// Issued asks awaiting retries.
#[derive(Debug, Default)]
pub struct AskLedger {
    records: Mutex<Vec<IssuedAsks>>,
}

fn state_hash(state: &Value) -> [u8; 32] {
    let bytes = match state {
        Value::String(text) => text.as_bytes().to_vec(),
        other => other.to_string().into_bytes(),
    };
    Sha256::digest(&bytes).into()
}

impl AskLedger {
    /// An empty ledger.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Remembers `record`.
    pub fn record(&self, record: IssuedAsks) {
        let mut records = self.records.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        records.retain(|r| r.expires > now);
        if records.len() >= MAX_RECORDS {
            records.remove(0);
        }
        records.push(record);
    }

    /// The live records (for tests and diagnostics).
    pub fn records(&self) -> Vec<IssuedAsks> {
        let now = Instant::now();
        self.records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|r| r.expires > now)
            .cloned()
            .collect()
    }

    fn find(&self, pick: impl Fn(&IssuedAsks) -> bool) -> Option<IssuedAsks> {
        let now = Instant::now();
        self.records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .rev()
            .find(|r| r.expires > now && pick(r))
            .cloned()
    }
}

/// Records the asks relayed to the host.
#[derive(Clone, Debug)]
pub struct AskRecorder {
    ledger: Arc<AskLedger>,
}

impl AskRecorder {
    /// A recorder writing to `ledger`.
    pub fn new(ledger: Arc<AskLedger>) -> Self {
        Self { ledger }
    }
}

impl Interceptor for AskRecorder {
    fn name(&self) -> &'static str {
        "ask_recorder"
    }

    fn stage(&self) -> Stage {
        Stage::FloorPost
    }

    fn interest(&self) -> Interest {
        Interest::hooks(Hook::ServerResult)
    }

    fn on_server_result(&self, cx: &mut FrameCtx, ev: &ServerResult<'_>) -> Verdict {
        if ev.result_type != ResultType::InputRequired {
            return Verdict::Allow;
        }
        let (Some(result), Some(parent)) = (ev.result, cx.correlated.as_ref()) else {
            return Verdict::Allow;
        };
        let keys = result
            .get("inputRequests")
            .and_then(Value::as_object)
            .map(|asks| asks.keys().cloned().collect())
            .unwrap_or_default();
        self.ledger.record(IssuedAsks {
            session: cx.session.id.clone(),
            parent_method: parent.method.clone(),
            parent_name: parent.name.clone(),
            args_digest: parent.args_digest,
            keys,
            request_state: result
                .get("requestState")
                .filter(|s| !s.is_null())
                .map(state_hash),
            expires: Instant::now() + TTL,
        });
        Verdict::Allow
    }
}

/// Checks MRTR retries against the ledger.
#[derive(Clone, Debug)]
pub struct AskCorrelation {
    ledger: Arc<AskLedger>,
}

impl AskCorrelation {
    /// A checker reading `ledger`.
    pub fn new(ledger: Arc<AskLedger>) -> Self {
        Self { ledger }
    }
}

fn tamper(why: &str) -> Verdict {
    Verdict::deny(
        AcCode::PolicyDenied,
        RULE_TAMPER,
        format!("MRTR retry does not match the issued request ({why})"),
    )
}

impl Interceptor for AskCorrelation {
    fn name(&self) -> &'static str {
        "ask_correlation"
    }

    fn stage(&self) -> Stage {
        Stage::FloorPre
    }

    fn interest(&self) -> Interest {
        Interest::hooks(Hook::ClientRequest)
    }

    fn on_client_request(&self, cx: &mut FrameCtx, ev: &ClientRequest<'_>) -> Verdict {
        let Some(params) = ev.params else {
            return Verdict::Allow;
        };
        let responses = params.get("inputResponses");
        let state = params.get("requestState").filter(|s| !s.is_null());
        if responses.is_none() && state.is_none() {
            return Verdict::Allow;
        }
        let name = ev
            .method
            .target_name_field()
            .and_then(|field| params.get(field))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let digest = args_digest(Some(params));
        let session = cx.session.id.clone();
        let record = match state.map(state_hash) {
            Some(hash) => self
                .ledger
                .find(|r| r.session == session && r.request_state == Some(hash)),
            None => self.ledger.find(|r| {
                r.session == session
                    && r.request_state.is_none()
                    && r.parent_method == *ev.method
                    && r.parent_name == name
                    && r.args_digest == digest
            }),
        };
        let Some(record) = record else {
            return tamper("no such request was asked about, or it expired");
        };
        if record.parent_method != *ev.method {
            return tamper("method changed");
        }
        if record.parent_name != name {
            return tamper("target name changed");
        }
        if record.args_digest != digest {
            return tamper("arguments changed");
        }
        let Some(responses) = responses.map(|r| r.as_object()) else {
            return Verdict::Allow; // a bare continuation with the issued state
        };
        let Some(responses) = responses else {
            return tamper("inputResponses is not an object");
        };
        if let Some(extra) = responses.keys().find(|key| !record.keys.contains(key)) {
            return tamper(&format!("key '{extra}' was never asked"));
        }
        Verdict::Allow
    }
}
