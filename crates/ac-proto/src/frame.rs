//! `Frame`: one JSON-RPC message as raw bytes plus its strictly parsed value.
//!
//! A frame is parsed once. Unless a verdict mutates it, [`Frame::encode`] returns the exact
//! bytes received (plan §4.1 rule 1).

use std::time::Instant;

use bytes::Bytes;
use serde_json::Value;

use crate::{
    Direction, InvalidReason, Kind, Limits, RpcId, StrictError, method::Method, strict_json,
};

/// The transport a frame arrived on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Transport {
    /// Newline-delimited JSON over stdio.
    Stdio,
    /// Streamable HTTP.
    Http,
}

/// Facts about how and when a frame arrived.
#[derive(Clone, Debug)]
pub struct FrameMeta {
    /// Per-session sequence number.
    pub seq: u64,
    /// When the frame was received.
    pub received_at: Instant,
    /// The transport it arrived on.
    pub transport: Transport,
    /// HTTP headers, for HTTP transports.
    pub headers: Option<http::HeaderMap>,
}

impl FrameMeta {
    /// Metadata for a frame received now, without headers.
    pub fn new(seq: u64, transport: Transport) -> Self {
        Self {
            seq,
            received_at: Instant::now(),
            transport,
            headers: None,
        }
    }
}

/// The envelope facts extracted once at decode time.
#[derive(Clone, Debug, PartialEq)]
pub struct Head {
    /// What the frame is.
    pub kind: Kind,
    /// The id, when present and valid (`None` for notifications, `null` ids and bad ids).
    pub id: Option<RpcId>,
    /// The method, when `method` is a string.
    pub method: Option<Method>,
}

/// One JSON-RPC message.
#[derive(Clone, Debug)]
pub struct Frame {
    raw: Bytes,
    value: Value,
    head: Head,
    dir: Direction,
    meta: FrameMeta,
    dirty: bool,
}

impl Frame {
    /// Strictly parses `raw` and classifies it. Only strict-parse failures are errors;
    /// a well-formed JSON value that isn't valid JSON-RPC decodes as [`Kind::Invalid`].
    pub fn decode(
        raw: Bytes,
        dir: Direction,
        meta: FrameMeta,
        lim: &Limits,
    ) -> Result<Self, StrictError> {
        let value = strict_json::parse(&raw, lim)?;
        let head = classify(&value);
        Ok(Self {
            raw,
            value,
            head,
            dir,
            meta,
            dirty: false,
        })
    }

    /// A frame we synthesize ourselves (a reply, a synthetic request). Its raw bytes are
    /// the serialized value, so it's clean.
    pub fn from_value(value: Value, dir: Direction, meta: FrameMeta) -> Self {
        let raw = Bytes::from(serde_json::to_vec(&value).unwrap_or_default());
        let head = classify(&value);
        Self {
            raw,
            value,
            head,
            dir,
            meta,
            dirty: false,
        }
    }

    /// A mutated copy: the body is replaced, the head re-derived, and the frame marked
    /// dirty. The raw ingress bytes, direction and metadata are kept.
    pub fn with_body(&self, value: Value) -> Self {
        Self {
            raw: self.raw.clone(),
            head: classify(&value),
            value,
            dir: self.dir,
            meta: self.meta.clone(),
            dirty: true,
        }
    }

    /// The bytes to send: the exact ingress bytes when clean, otherwise the serialized body.
    pub fn encode(&self) -> Bytes {
        if !self.dirty {
            return self.raw.clone();
        }
        // Serializing a `Value` can't fail (keys are strings, numbers are finite);
        // falling back to the ingress bytes keeps this total without panicking.
        serde_json::to_vec(&self.value).map_or_else(|_| self.raw.clone(), Bytes::from)
    }

    /// The frame kind.
    pub fn kind(&self) -> &Kind {
        &self.head.kind
    }

    /// The id, when present and valid.
    pub fn id(&self) -> Option<&RpcId> {
        self.head.id.as_ref()
    }

    /// The method, when present.
    pub fn method(&self) -> Option<&Method> {
        self.head.method.as_ref()
    }

    /// The extracted envelope facts.
    pub fn head(&self) -> &Head {
        &self.head
    }

    /// `params`, when present.
    pub fn params(&self) -> Option<&Value> {
        self.value.get("params")
    }

    /// `result`, when present.
    pub fn result(&self) -> Option<&Value> {
        self.value.get("result")
    }

    /// `error`, when present.
    pub fn error(&self) -> Option<&Value> {
        self.value.get("error")
    }

    /// The whole (possibly mutated) body.
    pub fn value(&self) -> &Value {
        &self.value
    }

    /// The exact bytes received.
    pub fn raw(&self) -> &Bytes {
        &self.raw
    }

    /// True after [`with_body`](Self::with_body).
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Which way the frame travels.
    pub fn dir(&self) -> Direction {
        self.dir
    }

    /// How and when the frame arrived.
    pub fn meta(&self) -> &FrameMeta {
        &self.meta
    }
}

/// Classifies a parsed JSON value as a JSON-RPC 2.0 message (plan §7.1).
pub fn classify(value: &Value) -> Head {
    let invalid = |reason, id, method| Head {
        kind: Kind::Invalid(reason),
        id,
        method,
    };
    let object = match value {
        Value::Array(_) => {
            return Head {
                kind: Kind::Batch,
                id: None,
                method: None,
            };
        }
        Value::Object(object) => object,
        _ => return invalid(InvalidReason::Shape, None, None),
    };

    let raw_id = object.get("id");
    let id = raw_id.and_then(RpcId::from_value);
    let method_value = object.get("method");
    let method = method_value.and_then(Value::as_str).map(Method::parse);

    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return invalid(InvalidReason::BadVersion, id, method);
    }
    let has_result = object.contains_key("result");
    let has_error = object.contains_key("error");
    if has_result && has_error {
        return invalid(InvalidReason::ResultAndError, id, method);
    }
    // An id that is present but neither an integer nor a string. `null` is valid only
    // on error responses.
    let bad_id = match raw_id {
        Some(Value::Null) => !has_error || method_value.is_some(),
        Some(raw) => id.is_none() && !raw.is_null(),
        None => false,
    };
    if bad_id {
        let raw = raw_id.cloned().unwrap_or(Value::Null);
        return invalid(InvalidReason::BadId(raw), None, method);
    }

    if method_value.is_some() {
        if method.is_none() || has_result || has_error {
            return invalid(InvalidReason::Shape, id, None);
        }
        let kind = if raw_id.is_some() {
            Kind::Request
        } else {
            Kind::Notification
        };
        return Head { kind, id, method };
    }
    if has_result {
        if id.is_none() {
            return invalid(InvalidReason::Shape, None, None);
        }
        return Head {
            kind: Kind::Response,
            id,
            method: None,
        };
    }
    if has_error {
        if raw_id.is_none() {
            return invalid(InvalidReason::Shape, None, None);
        }
        return Head {
            kind: Kind::ErrorResponse,
            id,
            method: None,
        };
    }
    invalid(InvalidReason::Shape, id, None)
}
