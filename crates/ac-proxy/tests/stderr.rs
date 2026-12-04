//! The child stderr pump.

use std::{
    io::Write,
    sync::{Arc, Mutex},
};

use ac_proxy::process::{
    ServerLog, spawn_stderr_pump,
    stderr::{MAX_LINE, sanitize},
};
use tokio::sync::mpsc;

#[derive(Clone, Default)]
struct Echo(Arc<Mutex<Vec<u8>>>);

impl Write for Echo {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

async fn pump(input: Vec<u8>) -> (String, Vec<ServerLog>) {
    let echo = Echo::default();
    let (tx, mut rx) = mpsc::channel(1024);
    spawn_stderr_pump(
        std::io::Cursor::new(input),
        Arc::from("s1"),
        Some(tx),
        echo.clone(),
    )
    .await
    .unwrap();
    let mut logs = Vec::new();
    while let Ok(log) = rx.try_recv() {
        logs.push(log);
    }
    let echoed = String::from_utf8(echo.0.lock().unwrap().clone()).unwrap();
    (echoed, logs)
}

#[tokio::test]
async fn stderr_lines_forwarded_and_sanitized() {
    let input = b"plain line\r\n\x1b[31mred\x1b[0m and\ttab\n\x1b]0;title\x07bell\x07 \x08back\nlast-no-newline".to_vec();
    let (echoed, logs) = pump(input).await;
    assert_eq!(
        echoed,
        "plain line\nred and\ttab\nbell back\nlast-no-newline\n"
    );
    let lines: Vec<&str> = logs.iter().map(|l| l.line.as_str()).collect();
    assert_eq!(
        lines,
        ["plain line", "red and\ttab", "bell back", "last-no-newline"]
    );
    assert!(logs.iter().all(|l| &*l.session == "s1" && l.ts_us > 0));
    assert_eq!(sanitize("a\u{9b}31mb\u{0}c"), "a31mbc");
}

#[tokio::test]
async fn stderr_pump_handles_invalid_utf8() {
    let mut input = b"bad \xff\xfe bytes\n".to_vec();
    input.extend(std::iter::repeat_n(b'x', MAX_LINE + 100));
    input.extend(b"\nafter\n");
    let (_, logs) = pump(input).await;
    assert_eq!(logs.len(), 3);
    assert_eq!(logs[0].line, "bad \u{fffd}\u{fffd} bytes");
    assert!(logs[1].line.ends_with('…'));
    assert_eq!(logs[1].line.chars().filter(|c| *c == 'x').count(), MAX_LINE);
    assert_eq!(logs[2].line, "after");
}
