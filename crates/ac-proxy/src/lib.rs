//! Proxy sessions and transport adapters (plan §7.3).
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

pub mod bridge;
pub mod control;
pub mod era;
pub mod http;
pub mod mux;
pub mod process;
pub mod refresh;
pub mod replay;
pub mod session;
pub mod stdio;
pub mod supervisor;

pub use session::{
    ControlCmd, ControlError, DownLink, ExitReason, Session, SessionConfig, SessionDeps,
    SessionExit, SessionHandle, UpLink,
};
