//! HTTP pieces shared by the proxy's HTTP transports and the UI hub.

pub mod client;
pub mod guard;

pub use client::{ClientOpts, UpstreamError, build_client};
