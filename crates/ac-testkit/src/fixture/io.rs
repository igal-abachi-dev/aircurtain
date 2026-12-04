//! The fixture's only stdout writer.

use std::time::Duration;

use serde_json::Value;
use tokio::{io::AsyncWriteExt, sync::mpsc};

use super::Behaviours;

/// One frame to write to stdout.
pub(crate) struct Out(pub Value);

/// Writes frames as single NDJSON lines, applying the output behaviours.
// The fixture is an MCP server: stdout is its protocol channel, and this task is its
// only writer.
#[allow(clippy::disallowed_methods)]
pub(crate) async fn write_loop(mut rx: mpsc::Receiver<Out>, behaviours: Behaviours) {
    let mut stdout = tokio::io::stdout();
    let mut malformed_pending = behaviours.malformed_json;
    while let Some(Out(frame)) = rx.recv().await {
        let mut line = match serde_json::to_vec(&frame) {
            Ok(line) => line,
            Err(error) => {
                log!("ac-fixture: cannot serialize a frame: {error}");
                continue;
            }
        };
        line.push(b'\n');
        if behaviours.stderr_noise {
            log!("ac-fixture: noise before a frame");
        }
        if malformed_pending {
            malformed_pending = false;
            if write_all(&mut stdout, b"{\"jsonrpc\":\"2.0\",malformed\n")
                .await
                .is_err()
            {
                return;
            }
        }
        let written = if behaviours.slow_drip {
            drip(&mut stdout, &line).await
        } else {
            write_all(&mut stdout, &line).await
        };
        if written.is_err() {
            log!("ac-fixture: stdout closed");
            return;
        }
    }
}

async fn write_all(stdout: &mut tokio::io::Stdout, bytes: &[u8]) -> std::io::Result<()> {
    stdout.write_all(bytes).await?;
    stdout.flush().await
}

/// Writes `bytes` in three chunks, 50 ms apart.
async fn drip(stdout: &mut tokio::io::Stdout, bytes: &[u8]) -> std::io::Result<()> {
    let third = bytes.len().div_ceil(3).max(1);
    for (n, chunk) in bytes.chunks(third).enumerate() {
        if n > 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        write_all(stdout, chunk).await?;
    }
    Ok(())
}
