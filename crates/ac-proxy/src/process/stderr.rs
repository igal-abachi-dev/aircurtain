//! The child stderr pump (plan §4.7 `stderr_pump`, §9.6 "Telemetry hygiene").

use std::{io::Write, sync::Arc};

use tokio::{
    io::{AsyncBufReadExt, AsyncRead, BufReader},
    sync::mpsc,
    task::JoinHandle,
};

/// The longest stderr line kept, in bytes; longer lines are cut and end with `…`.
pub const MAX_LINE: usize = 64 << 10;
/// Capacity of the server-log channel; lines are dropped when it is full.
pub const LOG_CAPACITY: usize = 1024;

/// One upstream stderr line, for the `server_logs` table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerLog {
    /// The session.
    pub session: Arc<str>,
    /// Microseconds since the epoch.
    pub ts_us: i64,
    /// The sanitized line.
    pub line: String,
}

/// Removes ANSI escape sequences and C0 controls (except tab), and DEL.
pub fn sanitize(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.peek() {
                // CSI: ESC [ params… final byte in @..~
                Some('[') => {
                    chars.next();
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                // OSC: ESC ] … BEL or ESC \
                Some(']') => {
                    chars.next();
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' {
                            break;
                        }
                        if c == '\u{1b}' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                // Two-character escapes.
                Some(_) => {
                    chars.next();
                }
                None => {}
            },
            '\t' => out.push(c),
            c if c.is_control() && (c < ' ' || c == '\u{7f}') => {}
            // C1 controls (U+0080..U+009F), including the 8-bit CSI.
            c if ('\u{80}'..='\u{9f}').contains(&c) => {}
            c => out.push(c),
        }
    }
    out
}

/// Reads one line of at most `MAX_LINE` bytes; the rest of an overlong line is
/// discarded. Returns `None` at EOF (or on a read error).
async fn read_line<R: AsyncRead + Unpin>(reader: &mut BufReader<R>) -> Option<(Vec<u8>, bool)> {
    let mut line = Vec::new();
    let mut truncated = false;
    loop {
        let buf = match reader.fill_buf().await {
            Ok(buf) => buf,
            Err(_) => return None,
        };
        if buf.is_empty() {
            return (!line.is_empty()).then_some((line, truncated));
        }
        let (chunk, used, done) = match buf.iter().position(|b| *b == b'\n') {
            Some(at) => (buf.get(..at).unwrap_or_default(), at + 1, true),
            None => (buf, buf.len(), false),
        };
        let room = MAX_LINE.saturating_sub(line.len());
        if chunk.len() > room {
            truncated = true;
        }
        line.extend_from_slice(chunk.get(..room.min(chunk.len())).unwrap_or_default());
        reader.consume(used);
        if done {
            return Some((line, truncated));
        }
    }
}

/// Microseconds since the epoch.
pub fn now_us() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_micros()).unwrap_or(i64::MAX))
}

/// Pumps the child's stderr until EOF: each line (lossy UTF-8, at most 64 KiB, cut with
/// `…`) is sanitized, written to `echo` (our stderr, the host's log) and `try_send`ed to
/// `logs` (dropped when the channel is full).
pub fn spawn_stderr_pump<R, W>(
    stderr: R,
    session: Arc<str>,
    logs: Option<mpsc::Sender<ServerLog>>,
    mut echo: W,
) -> JoinHandle<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: Write + Send + 'static,
{
    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr);
        while let Some((bytes, truncated)) = read_line(&mut reader).await {
            let bytes = bytes.strip_suffix(b"\r").unwrap_or(&bytes);
            let mut line = sanitize(&String::from_utf8_lossy(bytes));
            if truncated {
                line.push('…');
            }
            let _ = writeln!(echo, "{line}");
            let _ = echo.flush();
            if let Some(logs) = &logs {
                let _ = logs.try_send(ServerLog {
                    session: session.clone(),
                    ts_us: now_us(),
                    line,
                });
            }
        }
    })
}
