//! MCP wire protocol and frame handling.
//!
//! A pure crate: no process or network I/O. Untrusted bytes are parsed only through
//! [`strict_json`], and frames keep their raw bytes so they can be forwarded verbatim.
#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unreachable
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing,
        clippy::unreachable
    )
)]

pub mod batch;
pub mod codec;
pub mod errors;
pub mod event;
pub mod frame;
pub mod headers;
pub mod id;
pub mod limits;
pub mod meta;
pub mod method;
pub mod strict_json;
pub mod version;

pub use errors::AcCode;
pub use event::{Correlation, Event, NoCorrelation, normalize};
pub use frame::{Frame, FrameMeta, Head, Transport};
pub use id::{Direction, InvalidReason, Kind, RpcId};
pub use limits::Limits;
pub use meta::ResultType;
pub use method::{AskKind, Method, TaskMethod};
pub use strict_json::StrictError;
pub use version::{Era, ProtocolVersion};
