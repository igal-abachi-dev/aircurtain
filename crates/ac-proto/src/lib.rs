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

pub mod id;
pub mod limits;

pub use id::{Direction, InvalidReason, Kind, RpcId};
pub use limits::Limits;
