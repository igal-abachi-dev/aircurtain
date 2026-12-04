//! `hub.json` (plan §4.6 "UI hub election"): which process serves the UI.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// The file name, next to `traces.db`.
pub const HUB_FILE: &str = "hub.json";

/// What `hub.json` holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubInfo {
    /// The loopback port.
    pub port: u16,
    /// The hub's process id.
    pub pid: u32,
    /// Microseconds since the epoch.
    pub started_at: i64,
    /// The aircurtain version.
    pub version: String,
}

/// `<data dir>/hub.json`.
pub fn hub_path(data_dir: &Path) -> PathBuf {
    data_dir.join(HUB_FILE)
}

/// Writes `hub.json` atomically.
pub fn write_hub_file(data_dir: &Path, info: &HubInfo) -> Result<(), ac_engine::fsutil::FsError> {
    let bytes = serde_json::to_vec_pretty(info).unwrap_or_default();
    ac_engine::fsutil::atomic_write(&hub_path(data_dir), &bytes)
}

/// Reads `hub.json`, if it exists and parses.
pub fn read_hub_file(data_dir: &Path) -> Option<HubInfo> {
    let bytes = std::fs::read(hub_path(data_dir)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Deletes `hub.json` if it names `pid` (another hub may have taken over). Returns
/// whether it was removed.
pub fn remove_hub_file(data_dir: &Path, pid: u32) -> bool {
    match read_hub_file(data_dir) {
        Some(info) if info.pid == pid => std::fs::remove_file(hub_path(data_dir)).is_ok(),
        _ => false,
    }
}

/// How long the liveness probe may take.
pub const PROBE_TIMEOUT: Duration = Duration::from_millis(200);

/// Reads `hub.json` and confirms with `GET /api/v1/health` that a live aircurtain hub
/// answers on that port.
pub async fn find_hub(data_dir: &Path) -> Option<HubInfo> {
    let info = read_hub_file(data_dir)?;
    let health = tokio::time::timeout(PROBE_TIMEOUT, probe(info.port))
        .await
        .ok()??;
    let value: serde_json::Value = serde_json::from_str(&health).ok()?;
    (value.get("name").and_then(|n| n.as_str()) == Some("aircurtain")).then_some(info)
}

/// A minimal HTTP/1.1 GET of `/api/v1/health`; returns the body of a 200.
async fn probe(port: u16) -> Option<String> {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .ok()?;
    let request = format!(
        "GET /api/v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.ok()?;
    let mut response = Vec::new();
    stream
        .take(64 << 10)
        .read_to_end(&mut response)
        .await
        .ok()?;
    let text = String::from_utf8_lossy(&response);
    let (head, body) = text.split_once("\r\n\r\n")?;
    head.starts_with("HTTP/1.1 200").then(|| body.to_owned())
}
