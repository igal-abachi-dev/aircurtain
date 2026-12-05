//! The local RPC Optics hub API (plan §7.6).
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

pub mod assets;
pub mod control_client;
pub mod dto;
pub mod hub_file;
pub mod lock_writer;
pub mod policy_writer;
pub mod routes;
pub mod security;
pub mod server;
pub mod ws;

pub use hub_file::{HubInfo, find_hub, read_hub_file, remove_hub_file, write_hub_file};
pub use server::{AppState, BindError, bind_hub, bind_hub_with, router, serve};
pub use ws::WsHub;
