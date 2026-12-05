//! `ScriptedHost`: drives an MCP server (or a proxy in front of one) over stdio from tests.

use std::{
    collections::VecDeque,
    ffi::OsStr,
    io,
    process::{ExitStatus, Stdio},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command},
    sync::mpsc,
};

/// The default time to wait for any single reply or notification.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// The modern protocol version sent by [`ScriptedHost::discover_modern`].
pub const MODERN_VERSION: &str = "2026-07-28";

/// The legacy protocol version sent by [`ScriptedHost::initialize_legacy`].
pub const LEGACY_VERSION: &str = "2025-11-25";

/// Why a `ScriptedHost` operation failed. Every message says what was awaited.
#[derive(Debug, thiserror::Error)]
pub enum HostError {
    /// The program couldn't be started.
    #[error("cannot spawn {program}: {source}")]
    Spawn {
        /// The program that failed to start.
        program: String,
        /// The underlying error.
        source: io::Error,
    },
    /// Nothing matching arrived in time.
    #[error("timed out after {timeout:?} waiting for {what}")]
    Timeout {
        /// What was being awaited.
        what: String,
        /// How long we waited.
        timeout: Duration,
    },
    /// The server's stdout closed before a match arrived.
    #[error("stdout closed while waiting for {what}")]
    Closed {
        /// What was being awaited.
        what: String,
    },
    /// The server answered a request with a JSON-RPC error.
    #[error("{what} failed with JSON-RPC error {code}: {message}")]
    Rpc {
        /// The request that failed.
        what: String,
        /// The JSON-RPC error code.
        code: i64,
        /// The error message.
        message: String,
        /// The error `data`, if any (boxed to keep `HostError` small).
        data: Option<Box<Value>>,
    },
    /// stdin was already closed with [`ScriptedHost::close_stdin`].
    #[error("stdin is already closed")]
    StdinClosed,
    /// Writing to the server or waiting for it failed.
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    /// A frame couldn't be serialized.
    #[error("cannot serialize a frame: {0}")]
    Json(#[from] serde_json::Error),
}

/// Direction of a transcript line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineDir {
    /// Host → server (written to the server's stdin).
    ClientToServer,
    /// Server → host (read from the server's stdout).
    ServerToClient,
}

/// One raw line exchanged with the server.
#[derive(Clone, Debug)]
pub struct TranscriptLine {
    /// Which way the line went.
    pub dir: LineDir,
    /// Time since the host was spawned.
    pub at: Duration,
    /// The raw line, without its trailing newline.
    pub line: String,
}

type Shared<T> = Arc<Mutex<T>>;

fn lock<T>(shared: &Shared<T>) -> std::sync::MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A scripted MCP host speaking NDJSON over a child's stdio.
///
/// Requests get auto-incremented integer ids. Frames that arrive while waiting for
/// something else (notifications, server requests, other responses) are buffered and
/// can be claimed later.
pub struct ScriptedHost {
    child: Child,
    stdin: Option<ChildStdin>,
    incoming: mpsc::Receiver<Value>,
    buffered: VecDeque<Value>,
    stdout_raw: Shared<Vec<String>>,
    stderr: Shared<Vec<String>>,
    transcript: Shared<Vec<TranscriptLine>>,
    started: Instant,
    next_id: i64,
    timeout: Duration,
    modern_meta: Option<Value>,
}

impl ScriptedHost {
    /// Spawns `program` with `args`, piping all three stdio streams.
    pub fn spawn<I, S>(program: impl AsRef<OsStr>, args: I) -> Result<Self, HostError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        Self::spawn_with_env(program, args, std::iter::empty::<(&str, &str)>())
    }

    /// [`spawn`](Self::spawn) with extra environment variables.
    // Tests drive servers directly; the proxy's process rules don't apply here.
    #[allow(clippy::disallowed_methods)]
    pub fn spawn_with_env<I, S, E, K, V>(
        program: impl AsRef<OsStr>,
        args: I,
        env: E,
    ) -> Result<Self, HostError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
        E: IntoIterator<Item = (K, V)>,
        K: AsRef<OsStr>,
        V: AsRef<OsStr>,
    {
        let program = program.as_ref();
        let mut child = Command::new(program)
            .args(args)
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|source| HostError::Spawn {
                program: program.to_string_lossy().into_owned(),
                source,
            })?;
        let started = Instant::now();
        let stdout_raw = Shared::default();
        let stderr = Shared::default();
        let transcript = Shared::default();
        let (tx, incoming) = mpsc::channel(1024);
        if let Some(stdout) = child.stdout.take() {
            tokio::spawn(read_stdout(
                stdout,
                tx,
                Arc::clone(&stdout_raw),
                Arc::clone(&transcript),
                started,
            ));
        }
        if let Some(err) = child.stderr.take() {
            tokio::spawn(read_stderr(err, Arc::clone(&stderr)));
        }
        Ok(Self {
            stdin: child.stdin.take(),
            child,
            incoming,
            buffered: VecDeque::new(),
            stdout_raw,
            stderr,
            transcript,
            started,
            next_id: 0,
            timeout: DEFAULT_TIMEOUT,
            modern_meta: None,
        })
    }

    /// Sets the per-call timeout (default 5 s).
    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// Sends modern `_meta` with every later request whose params lack it.
    pub fn set_modern_meta(&mut self, meta: Option<Value>) {
        self.modern_meta = meta;
    }

    /// Writes one raw line (a newline is appended).
    pub async fn send_raw(&mut self, line: &str) -> Result<(), HostError> {
        let stdin = self.stdin.as_mut().ok_or(HostError::StdinClosed)?;
        let mut bytes = Vec::with_capacity(line.len() + 1);
        bytes.extend_from_slice(line.as_bytes());
        bytes.push(b'\n');
        stdin.write_all(&bytes).await?;
        stdin.flush().await?;
        lock(&self.transcript).push(TranscriptLine {
            dir: LineDir::ClientToServer,
            at: self.started.elapsed(),
            line: line.to_owned(),
        });
        Ok(())
    }

    /// Serializes `frame` and writes it as one line.
    pub async fn send(&mut self, frame: &Value) -> Result<(), HostError> {
        let line = serde_json::to_string(frame)?;
        self.send_raw(&line).await
    }

    /// Sends a request with the next integer id and returns its `result`, or
    /// [`HostError::Rpc`] for an error response.
    pub async fn request(&mut self, method: &str, params: Value) -> Result<Value, HostError> {
        let timeout = self.timeout;
        self.request_with_timeout(method, params, timeout).await
    }

    /// [`request`](Self::request) with an explicit timeout.
    pub async fn request_with_timeout(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, HostError> {
        self.next_id += 1;
        let id = self.next_id;
        let params = self.with_meta(params);
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await?;
        let what = format!("the response to {method} (id {id})");
        let response = self
            .wait_for(&what, timeout, |frame| is_response_to(frame, id))
            .await?;
        if let Some(error) = response.get("error") {
            return Err(HostError::Rpc {
                what: format!("{method} (id {id})"),
                code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
                message: error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                data: error.get("data").cloned().map(Box::new),
            });
        }
        Ok(response.get("result").cloned().unwrap_or(Value::Null))
    }

    /// Sends a notification.
    pub async fn notify(&mut self, method: &str, params: Value) -> Result<(), HostError> {
        let mut frame = json!({"jsonrpc": "2.0", "method": method});
        if !params.is_null() {
            frame["params"] = params;
        }
        self.send(&frame).await
    }

    /// Waits for a server→host notification or request with `method`.
    pub async fn expect_notification(
        &mut self,
        method: &str,
        timeout: Duration,
    ) -> Result<Value, HostError> {
        let what = format!("a {method} message");
        self.wait_for(&what, timeout, |frame| {
            frame.get("method").and_then(Value::as_str) == Some(method)
        })
        .await
    }

    /// Legacy handshake: sends `initialize` (version 2025-11-25), then
    /// `notifications/initialized`, and returns the initialize result.
    pub async fn initialize_legacy(&mut self) -> Result<Value, HostError> {
        let result = self
            .request(
                "initialize",
                json!({
                    "protocolVersion": LEGACY_VERSION,
                    "capabilities": {},
                    "clientInfo": {"name": "scripted-host", "version": env!("CARGO_PKG_VERSION")},
                }),
            )
            .await?;
        self.notify("notifications/initialized", Value::Null)
            .await?;
        Ok(result)
    }

    /// Modern start: from now on every request carries `_meta` for 2026-07-28; sends
    /// `server/discover` and returns its result.
    pub async fn discover_modern(&mut self) -> Result<Value, HostError> {
        self.modern_meta = Some(json!({
            "io.modelcontextprotocol/protocolVersion": MODERN_VERSION,
            "io.modelcontextprotocol/clientInfo": {
                "name": "scripted-host",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "io.modelcontextprotocol/clientCapabilities": {},
        }));
        self.request("server/discover", json!({})).await
    }

    /// The live stderr buffer, to watch while a request is waiting (an OAuth sign-in
    /// URL, say).
    pub fn stderr_handle(&self) -> Arc<Mutex<Vec<String>>> {
        Arc::clone(&self.stderr)
    }

    /// Every stderr line received so far.
    pub fn stderr_lines(&self) -> Vec<String> {
        lock(&self.stderr).clone()
    }

    /// Every raw stdout line received so far, exactly as read (for byte-identity tests).
    pub fn stdout_raw_lines(&self) -> Vec<String> {
        lock(&self.stdout_raw).clone()
    }

    /// Every line exchanged so far, in order, both directions.
    pub fn transcript(&self) -> Vec<TranscriptLine> {
        lock(&self.transcript).clone()
    }

    /// Frames received while waiting for something else, not yet claimed.
    pub fn buffered(&self) -> impl Iterator<Item = &Value> {
        self.buffered.iter()
    }

    /// Closes the server's stdin (EOF).
    pub fn close_stdin(&mut self) {
        self.stdin = None;
    }

    /// Waits for the server to exit, up to the per-call timeout.
    pub async fn wait(&mut self) -> Result<ExitStatus, HostError> {
        match tokio::time::timeout(self.timeout, self.child.wait()).await {
            Ok(status) => Ok(status?),
            Err(_) => Err(HostError::Timeout {
                what: "the server to exit".into(),
                timeout: self.timeout,
            }),
        }
    }

    /// Kills the server and reaps it.
    pub async fn kill(&mut self) -> Result<(), HostError> {
        self.child.kill().await?;
        Ok(())
    }

    /// The server's process id, while it runs.
    pub fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    fn with_meta(&self, mut params: Value) -> Value {
        let Some(meta) = &self.modern_meta else {
            return params;
        };
        if params.is_null() {
            params = json!({});
        }
        if let Some(object) = params.as_object_mut() {
            object.entry("_meta").or_insert_with(|| meta.clone());
        }
        params
    }

    /// Returns the first buffered or incoming frame matching `pred`, buffering the rest.
    async fn wait_for(
        &mut self,
        what: &str,
        timeout: Duration,
        pred: impl Fn(&Value) -> bool,
    ) -> Result<Value, HostError> {
        if let Some(index) = self.buffered.iter().position(&pred)
            && let Some(frame) = self.buffered.remove(index)
        {
            return Ok(frame);
        }
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match tokio::time::timeout_at(deadline, self.incoming.recv()).await {
                Err(_) => {
                    return Err(HostError::Timeout {
                        what: what.to_owned(),
                        timeout,
                    });
                }
                Ok(None) => {
                    return Err(HostError::Closed {
                        what: what.to_owned(),
                    });
                }
                Ok(Some(frame)) if pred(&frame) => return Ok(frame),
                Ok(Some(frame)) => self.buffered.push_back(frame),
            }
        }
    }
}

fn is_response_to(frame: &Value, id: i64) -> bool {
    frame.get("method").is_none()
        && frame.get("id").and_then(Value::as_i64) == Some(id)
        && (frame.get("result").is_some() || frame.get("error").is_some())
}

async fn read_stdout(
    stdout: impl AsyncRead + Unpin,
    tx: mpsc::Sender<Value>,
    raw: Shared<Vec<String>>,
    transcript: Shared<Vec<TranscriptLine>>,
    started: Instant,
) {
    let mut reader = BufReader::new(stdout);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let line = buf.strip_suffix(b"\n").unwrap_or(&buf);
        let line = String::from_utf8_lossy(line).into_owned();
        lock(&raw).push(line.clone());
        lock(&transcript).push(TranscriptLine {
            dir: LineDir::ServerToClient,
            at: started.elapsed(),
            line: line.clone(),
        });
        let text = line.strip_suffix('\r').unwrap_or(&line);
        if let Ok(frame) = serde_json::from_str::<Value>(text)
            && tx.send(frame).await.is_err()
        {
            return;
        }
    }
}

async fn read_stderr(stderr: impl AsyncRead + Unpin, lines: Shared<Vec<String>>) {
    let mut reader = BufReader::new(stderr);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let line = String::from_utf8_lossy(&buf);
        lock(&lines).push(line.trim_end_matches(['\r', '\n']).to_owned());
    }
}
