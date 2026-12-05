//! `ChaosTransport` (plan §11.1, the bench chaos column): a relay between the session and
//! the server's stdio that injects server-directed faults.
//!
//! The session (the real pipeline) talks to [`ChaosTransport::spawn`]'s `StdioUp` as if it
//! were the child; the relay forwards both ways and, on command:
//! - writes a malformed line (truncated JSON, invalid UTF-8, `"jsonrpc":"1.0"`) to the
//!   server's stdin;
//! - stops reading the server's stdout for a while (`slow_reader`);
//! - kills the server and starts it again (`restart`, modern era only: a legacy server
//!   would need a new handshake), answering every request in flight with an error so the
//!   host never hangs.
//!
//! Host-side faults (cancel, burst, duplicates) go through the session as ordinary traffic;
//! see the runner.

use std::{collections::BTreeMap, time::Duration};

use ac_proto::{Direction, Frame, FrameMeta, Limits, RpcId, Transport};
use ac_proxy::{
    process::ResolvedCommand,
    stdio::{SeqCounter, StdioUp, UpEvent},
};
use bytes::Bytes;
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::Instant,
};

use super::plan::MalformedKind;

/// The JSON-RPC error code of requests lost to a restart.
pub const RESTART_ERROR: i64 = -32603;

/// The line a `malformed_frame` fault writes.
pub fn malformed_bytes(kind: MalformedKind) -> Bytes {
    match kind {
        MalformedKind::Truncated => {
            Bytes::from_static(br#"{"jsonrpc":"2.0","id":"chaos-truncated","method":"tools/li"#)
        }
        MalformedKind::InvalidUtf8 => Bytes::from_static(
            b"{\"jsonrpc\":\"2.0\",\"id\":\"chaos-utf8\",\"method\":\"\xff\xfe\x80\"}",
        ),
        MalformedKind::WrongVersion => {
            Bytes::from_static(br#"{"jsonrpc":"1.0","id":"chaos-version","method":"ping"}"#)
        }
    }
}

enum Ctl {
    Inject(Bytes, oneshot::Sender<bool>),
    Pause(Duration),
    Restart(oneshot::Sender<Result<(), String>>),
}

/// The handle on a running relay.
#[derive(Debug)]
pub struct ChaosTransport {
    ctl: mpsc::Sender<Ctl>,
    task: JoinHandle<()>,
}

impl std::fmt::Debug for Ctl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Inject(..) => "Inject",
            Self::Pause(_) => "Pause",
            Self::Restart(_) => "Restart",
        })
    }
}

struct Relay {
    cmd: ResolvedCommand,
    limits: Limits,
    seq: SeqCounter,
    session: std::sync::Arc<str>,
    child: StdioUp,
    child_open: bool,
    to_session: mpsc::Sender<UpEvent>,
    from_session: mpsc::Receiver<Bytes>,
    ctl: mpsc::Receiver<Ctl>,
    paused_until: Option<Instant>,
    /// Requests the session sent that the server hasn't answered (id → JSON id).
    pending: BTreeMap<RpcId, Value>,
}

impl ChaosTransport {
    /// Spawns `cmd` behind a relay. Returns the handle and the link to give the session.
    pub fn spawn(
        cmd: ResolvedCommand,
        limits: Limits,
        seq: SeqCounter,
        session: std::sync::Arc<str>,
    ) -> Result<(Self, StdioUp), String> {
        let child = StdioUp::spawn(&cmd, &limits, seq.clone(), session.clone(), None)
            .map_err(|e| e.to_string())?;
        let (events_tx, events_rx) = mpsc::channel(64);
        let (out_tx, out_rx) = mpsc::channel(64);
        let (ctl_tx, ctl_rx) = mpsc::channel(8);
        let relay = Relay {
            cmd,
            limits,
            seq,
            session,
            child,
            child_open: true,
            to_session: events_tx,
            from_session: out_rx,
            ctl: ctl_rx,
            paused_until: None,
            pending: BTreeMap::new(),
        };
        let task = tokio::spawn(relay.run());
        Ok((
            Self { ctl: ctl_tx, task },
            StdioUp::from_channels(events_rx, out_tx),
        ))
    }

    /// Writes `bytes` as one line to the server's stdin. False when the relay is gone.
    pub async fn inject(&self, bytes: Bytes) -> bool {
        let (tx, rx) = oneshot::channel();
        if self.ctl.send(Ctl::Inject(bytes, tx)).await.is_err() {
            return false;
        }
        rx.await.unwrap_or(false)
    }

    /// Writes a malformed line of `kind`.
    pub async fn malformed(&self, kind: MalformedKind) -> bool {
        self.inject(malformed_bytes(kind)).await
    }

    /// Stops reading the server's stdout for `pause`.
    pub async fn slow_reader(&self, pause: Duration) {
        let _ = self.ctl.send(Ctl::Pause(pause)).await;
    }

    /// Kills the server and starts a new one; requests in flight get a
    /// [`RESTART_ERROR`] response.
    pub async fn restart(&self) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.ctl
            .send(Ctl::Restart(tx))
            .await
            .map_err(|_| "the relay ended".to_owned())?;
        rx.await.map_err(|_| "the relay ended".to_owned())?
    }

    /// Waits for the relay to end (after the session closed its side).
    pub async fn join(self) {
        drop(self.ctl);
        let _ = self.task.await;
    }
}

impl Relay {
    async fn run(mut self) {
        loop {
            let paused = self.paused_until;
            tokio::select! {
                cmd = self.ctl.recv() => match cmd {
                    Some(cmd) => self.on_ctl(cmd).await,
                    // The handle is gone: keep relaying until the session closes.
                    None => {
                        self.relay_only().await;
                        break;
                    }
                },
                bytes = self.from_session.recv() => match bytes {
                    Some(bytes) => self.send_child(bytes).await,
                    None => break,
                },
                event = self.child.events.recv(), if self.child_open && paused.is_none() => {
                    self.on_child(event).await;
                }
                () = sleep_until(paused), if paused.is_some() => self.paused_until = None,
            }
        }
        self.stop_child().await;
    }

    /// The loop without control commands.
    async fn relay_only(&mut self) {
        loop {
            let paused = self.paused_until;
            tokio::select! {
                bytes = self.from_session.recv() => match bytes {
                    Some(bytes) => self.send_child(bytes).await,
                    None => return,
                },
                event = self.child.events.recv(), if self.child_open && paused.is_none() => {
                    self.on_child(event).await;
                }
                () = sleep_until(paused), if paused.is_some() => self.paused_until = None,
            }
        }
    }

    async fn on_ctl(&mut self, cmd: Ctl) {
        match cmd {
            Ctl::Inject(bytes, reply) => {
                let ok = self.child.out.send(bytes).await.is_ok();
                let _ = reply.send(ok);
            }
            Ctl::Pause(pause) => self.paused_until = Some(Instant::now() + pause),
            Ctl::Restart(reply) => {
                let _ = reply.send(self.restart().await);
            }
        }
    }

    async fn send_child(&mut self, bytes: Bytes) {
        if let Ok(value) = serde_json::from_slice::<Value>(&bytes)
            && value.get("method").is_some()
            && let Some(raw) = value.get("id")
            && let Some(id) = RpcId::from_value(raw)
        {
            self.pending.insert(id, raw.clone());
        }
        let _ = self.child.out.send(bytes).await;
    }

    async fn on_child(&mut self, event: Option<UpEvent>) {
        let event = event.unwrap_or(UpEvent::Closed);
        match &event {
            UpEvent::Frame(frame) if frame.method().is_none() => {
                if let Some(id) = frame.id() {
                    self.pending.remove(id);
                }
            }
            UpEvent::Closed => self.child_open = false,
            _ => {}
        }
        let _ = self.to_session.send(event).await;
    }

    async fn stop_child(&mut self) {
        if let Some(tree) = self.child.tree.take() {
            let _ = tree.shutdown(Duration::from_secs(2)).await;
        }
    }

    async fn restart(&mut self) -> Result<(), String> {
        if let Some(mut tree) = self.child.tree.take() {
            let _ = tree.kill().await;
        }
        let child = StdioUp::spawn(
            &self.cmd,
            &self.limits,
            self.seq.clone(),
            self.session.clone(),
            None,
        )
        .map_err(|e| format!("restart failed: {e}"))?;
        self.child = child;
        self.child_open = true;
        self.paused_until = None;
        for (_, raw) in std::mem::take(&mut self.pending) {
            let error = json!({"jsonrpc": "2.0", "id": raw, "error": {
                "code": RESTART_ERROR,
                "message": "aircurtain bench chaos: the server was restarted mid-call",
            }});
            let frame = Frame::from_value(
                error,
                Direction::ServerToHost,
                FrameMeta::new(0, Transport::Stdio),
            );
            let _ = self.to_session.send(UpEvent::Frame(frame)).await;
        }
        Ok(())
    }
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}
