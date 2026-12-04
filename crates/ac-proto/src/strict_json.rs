//! The only parser for untrusted frames (plan §4.1 rule 2, ADR-0004).
//!
//! Rejects duplicate object keys at any depth (a parser-differential defence), nesting
//! deeper than [`Limits::max_depth`], frames larger than [`Limits::max_frame_bytes`]
//! (checked before parsing), invalid UTF-8 and trailing bytes.
//!
//! ac-proto enables serde_json's `float_roundtrip` feature, so floats parse exactly and a
//! mutated frame re-serializes untouched numbers bit-for-bit.

use std::{cell::RefCell, fmt};

use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};

use crate::Limits;

/// Absolute nesting ceiling, whatever [`Limits::max_depth`] says, so a misconfigured
/// limit can never overflow the stack (serde_json's own limit is disabled; see [`parse`]).
pub const HARD_MAX_DEPTH: usize = 256;

/// Why a frame was rejected.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum StrictError {
    /// The frame is larger than the cap.
    #[error("frame is {len} bytes, larger than the {max}-byte limit")]
    TooLarge {
        /// The frame's length.
        len: usize,
        /// The configured maximum.
        max: usize,
    },
    /// Arrays/objects nest deeper than the cap.
    #[error("JSON nests deeper than the limit of {max}")]
    TooDeep {
        /// The configured maximum depth.
        max: usize,
    },
    /// An object repeats a key.
    #[error("duplicate key {key:?} in the object at {path:?}")]
    DuplicateKey {
        /// The repeated key.
        key: String,
        /// JSON Pointer of the object holding the duplicate (`""` is the root).
        path: String,
    },
    /// Invalid JSON, invalid UTF-8, or trailing bytes.
    #[error("invalid JSON at line {line}, column {column}: {message}")]
    Syntax {
        /// 1-based line.
        line: usize,
        /// 1-based column.
        column: usize,
        /// serde_json's description.
        message: String,
    },
}

/// Strictly parses one JSON value.
///
/// The size check runs before any parsing. serde_json's built-in recursion limit is
/// disabled (it stops at 127 levels) and replaced by [`Limits::max_depth`], enforced
/// before descending, and capped by [`HARD_MAX_DEPTH`].
pub fn parse(bytes: &[u8], lim: &Limits) -> Result<Value, StrictError> {
    if bytes.len() > lim.max_frame_bytes {
        return Err(StrictError::TooLarge {
            len: bytes.len(),
            max: lim.max_frame_bytes,
        });
    }
    let max_depth = lim.max_depth.min(HARD_MAX_DEPTH);
    let pending = RefCell::new(None);
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    deserializer.disable_recursion_limit();
    let seed = Strict {
        depth: 0,
        max_depth,
        pending: &pending,
    };
    let result = seed
        .deserialize(&mut deserializer)
        .and_then(|value| deserializer.end().map(|()| value));
    result.map_err(|error| {
        pending
            .into_inner()
            .unwrap_or_else(|| classify(&error, max_depth))
    })
}

fn classify(error: &serde_json::Error, max_depth: usize) -> StrictError {
    let message = error.to_string();
    if message.contains("recursion limit exceeded") {
        return StrictError::TooDeep { max: max_depth };
    }
    // serde_json appends " at line L column C"; keep only the description.
    let message = message
        .rsplit_once(" at line ")
        .map_or(message.as_str(), |(head, _)| head)
        .to_owned();
    StrictError::Syntax {
        line: error.line(),
        column: error.column(),
        message,
    }
}

/// The visitor. Errors found here are stashed in `pending` (serde's error type is
/// opaque); on the way out each enclosing container prepends its key or index, so a
/// duplicate's path costs nothing on the success path.
#[derive(Clone, Copy)]
struct Strict<'p> {
    depth: usize,
    max_depth: usize,
    pending: &'p RefCell<Option<StrictError>>,
}

impl Strict<'_> {
    fn fail<E: de::Error>(&self, error: StrictError) -> E {
        let message = error.to_string();
        *self.pending.borrow_mut() = Some(error);
        E::custom(message)
    }

    fn enter<E: de::Error>(self) -> Result<Self, E> {
        let depth = self.depth + 1;
        if depth > self.max_depth {
            return Err(self.fail(StrictError::TooDeep {
                max: self.max_depth,
            }));
        }
        Ok(Self { depth, ..self })
    }

    /// Prepends `/segment` to a pending duplicate-key path.
    fn prefix(&self, segment: &str) {
        if let Some(StrictError::DuplicateKey { path, .. }) = &mut *self.pending.borrow_mut() {
            let escaped = segment.replace('~', "~0").replace('/', "~1");
            path.insert_str(0, &format!("/{escaped}"));
        }
    }
}

impl<'de> DeserializeSeed<'de> for Strict<'_> {
    type Value = Value;

    fn deserialize<D: de::Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Strict<'_> {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value with unique object keys")
    }

    fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Value, E> {
        Ok(Value::Number(value.into()))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Value, E> {
        Ok(Value::Number(value.into()))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Value, E> {
        Number::from_f64(value)
            .map(Value::Number)
            .ok_or_else(|| E::custom("non-finite number"))
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Value, E> {
        Ok(Value::String(value.to_owned()))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<Value, E> {
        Ok(Value::String(value))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let inner = self.enter()?;
        let mut values = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(64));
        loop {
            match seq.next_element_seed(inner) {
                Ok(Some(value)) => values.push(value),
                Ok(None) => return Ok(Value::Array(values)),
                Err(error) => {
                    self.prefix(&values.len().to_string());
                    return Err(error);
                }
            }
        }
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let inner = self.enter()?;
        let mut object = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            let value = match map.next_value_seed(inner) {
                Ok(value) => value,
                Err(error) => {
                    self.prefix(&key);
                    return Err(error);
                }
            };
            if object.contains_key(&key) {
                return Err(self.fail(StrictError::DuplicateKey {
                    key,
                    path: String::new(),
                }));
            }
            object.insert(key, value);
        }
        Ok(Value::Object(object))
    }
}
