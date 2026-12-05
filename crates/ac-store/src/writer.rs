//! The `StoreWriter` thread (plan §13 "Access pattern", §4.1 rule 4).
//!
//! One OS thread owns the writer connection. It blocks for the first message, drains up
//! to 511 more (or until 25 ms pass) and commits them in one `BEGIN IMMEDIATE`
//! transaction. [`StoreWriterHandle::emit`] only ever `try_send`s: when the channel is
//! full the event is dropped and counted, so frames are never delayed by telemetry.

use std::{
    io::Write as _,
    path::Path,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use ac_engine::{
    Finding, FrameStatus, Origin, StoreControl, StoreRecord, TelemetrySink, TraceEvent,
    finding::{Action, Layer, Severity},
};
use ac_proto::{Direction, Kind};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TrySendError, bounded};
use rusqlite::{Connection, OptionalExtension as _, Transaction, TransactionBehavior};

use crate::{
    StoreError, now_us,
    redact::Redactor,
    retention::{self, RetentionPolicy},
    rows::{BenchRunRow, BenchTrialRow, HoldRow, SessionRow, SnapshotRow},
};

/// Queue capacity.
pub const CHANNEL_CAPACITY: usize = 8_192;
/// Messages per transaction.
pub const MAX_BATCH: usize = 512;
/// How long a batch keeps collecting after its first message.
pub const BATCH_WINDOW: Duration = Duration::from_millis(25);
/// Bytes stored per payload by default.
pub const DEFAULT_PAYLOAD_CAP: usize = 1 << 20;
/// Bytes of each payload indexed for full-text search.
pub const FTS_BODY_CAP: usize = 64 << 10;
/// How long `control` waits for queue space.
pub const CONTROL_TIMEOUT: Duration = Duration::from_secs(1);
/// How often retention runs on the writer thread.
pub const RETENTION_EVERY: Duration = Duration::from_secs(10 * 60);
/// The rule of the finding added when a payload is truncated.
pub const RULE_TRUNCATED: &str = "store.truncated";

/// One unit of work for the writer.
#[derive(Debug)]
pub enum StoreMsg {
    /// A frame and its findings.
    Trace(Box<TraceEvent>),
    /// Insert or replace a session.
    SessionUpsert(SessionRow),
    /// Mark a session ended.
    SessionEnd {
        /// The session.
        id: String,
        /// Microseconds since the epoch.
        ended_at: i64,
        /// The upstream's exit code.
        exit_code: Option<i64>,
    },
    /// A finding with no frame.
    Finding {
        /// The session.
        session_id: String,
        /// The finding.
        finding: Box<Finding>,
    },
    /// One upstream stderr line.
    ServerLog {
        /// The session.
        session_id: String,
        /// Microseconds since the epoch.
        ts_us: i64,
        /// The line.
        line: String,
    },
    /// Record (or touch) a catalog item version.
    CatalogSnapshot(SnapshotRow),
    /// Insert or update a hold.
    HoldUpdate(HoldRow),
    /// Insert or replace a bench run.
    BenchRun(BenchRunRow),
    /// Insert a bench trial.
    BenchTrial(BenchTrialRow),
    /// Run retention now.
    Retention(RetentionPolicy),
    /// Answered once everything queued before it is handled: `Err` when a write queued
    /// before it (since the previous flush) failed and its batch was dropped.
    Flush(Sender<Result<(), String>>),
    /// Commit what's queued, then stop the thread.
    Shutdown,
}

/// Writer settings.
#[derive(Clone, Debug)]
pub struct WriterConfig {
    /// Bytes stored per payload.
    pub payload_cap: usize,
    /// Applied to every stored payload.
    pub redactor: Redactor,
    /// Run at startup and every 10 minutes, when set.
    pub retention: Option<RetentionPolicy>,
}

impl Default for WriterConfig {
    fn default() -> Self {
        Self {
            payload_cap: DEFAULT_PAYLOAD_CAP,
            redactor: Redactor::default(),
            retention: None,
        }
    }
}

/// Starts writer threads.
#[derive(Debug)]
pub struct StoreWriter;

impl StoreWriter {
    /// Opens `path` as the writer and starts the thread with default settings.
    pub fn spawn(path: &Path) -> Result<StoreWriterHandle, StoreError> {
        Self::spawn_with(path, WriterConfig::default())
    }

    /// Opens `path` as the writer and starts the thread.
    pub fn spawn_with(path: &Path, config: WriterConfig) -> Result<StoreWriterHandle, StoreError> {
        let (handle, _) = Self::start(path, config, false)?;
        Ok(handle)
    }

    /// For tests: a writer whose thread waits until the returned sender is used (or
    /// dropped) before it reads the queue, so the queue can be filled.
    #[doc(hidden)]
    pub fn spawn_stalled(path: &Path) -> Result<(StoreWriterHandle, Sender<()>), StoreError> {
        let (handle, release) = Self::start(path, WriterConfig::default(), true)?;
        let release = release.ok_or(StoreError::Writer("no release channel"))?;
        Ok((handle, release))
    }

    fn start(
        path: &Path,
        config: WriterConfig,
        stalled: bool,
    ) -> Result<(StoreWriterHandle, Option<Sender<()>>), StoreError> {
        let conn = crate::open_writer(path)?;
        let (tx, rx) = bounded(CHANNEL_CAPACITY);
        let dropped = Arc::new(AtomicU64::new(0));
        let (release_tx, release_rx) = if stalled {
            let (t, r) = bounded::<()>(1);
            (Some(t), Some(r))
        } else {
            (None, None)
        };
        let thread_dropped = dropped.clone();
        let thread = std::thread::Builder::new()
            .name("ac-store-writer".into())
            .spawn(move || {
                if let Some(release) = release_rx {
                    let _ = release.recv();
                }
                Worker {
                    conn,
                    config,
                    dropped: thread_dropped,
                    failed: None,
                }
                .run(&rx);
            })
            .map_err(|source| StoreError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        let handle = StoreWriterHandle {
            tx,
            dropped,
            thread: Arc::new(Mutex::new(Some(thread))),
        };
        Ok((handle, release_tx))
    }
}

/// A cheap, cloneable handle to the writer thread.
#[derive(Clone, Debug)]
pub struct StoreWriterHandle {
    tx: Sender<StoreMsg>,
    dropped: Arc<AtomicU64>,
    thread: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl StoreWriterHandle {
    /// Sends an important row (session, hold, …), waiting up to 1 s for queue space.
    pub fn control(&self, msg: StoreMsg) -> Result<(), StoreError> {
        self.tx
            .send_timeout(msg, CONTROL_TIMEOUT)
            .map_err(|_| StoreError::Writer("queue full or writer stopped"))
    }

    /// Waits until everything queued so far is committed. Fails if a write queued since
    /// the previous flush was lost ([`StoreError::WriteFailed`]).
    pub fn flush(&self, timeout: Duration) -> Result<(), StoreError> {
        let (tx, rx) = bounded(1);
        self.control(StoreMsg::Flush(tx))?;
        rx.recv_timeout(timeout)
            .map_err(|_| StoreError::Writer("flush timed out"))?
            .map_err(StoreError::WriteFailed)
    }

    /// Trace events (and failed batches) dropped so far.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Commits what's queued and stops the thread. Later sends fail.
    pub fn shutdown(&self) -> Result<(), StoreError> {
        self.control(StoreMsg::Shutdown)?;
        let thread = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(thread) = thread {
            thread
                .join()
                .map_err(|_| StoreError::Writer("writer thread panicked"))?;
        }
        Ok(())
    }
}

impl StoreWriterHandle {
    fn record_msg(rec: StoreRecord) -> StoreMsg {
        match rec {
            StoreRecord::Session(row) => StoreMsg::SessionUpsert(*row),
            StoreRecord::Hold(row) => StoreMsg::HoldUpdate(*row),
            StoreRecord::BenchRun(row) => StoreMsg::BenchRun(*row),
            StoreRecord::BenchTrial(row) => StoreMsg::BenchTrial(*row),
            StoreRecord::SessionEnd {
                id,
                ended_at,
                exit_code,
            } => StoreMsg::SessionEnd {
                id,
                ended_at,
                exit_code,
            },
            StoreRecord::CatalogSnapshot {
                server,
                kind,
                item,
                sha256,
                canonical,
                ts_us,
            } => StoreMsg::CatalogSnapshot(SnapshotRow {
                server,
                kind,
                item,
                sha256,
                canonical,
                first_seen: ts_us,
                last_seen: ts_us,
            }),
            StoreRecord::ServerLog {
                session_id,
                ts_us,
                line,
            } => StoreMsg::ServerLog {
                session_id,
                ts_us,
                line,
            },
            StoreRecord::Finding {
                session_id,
                finding,
            } => StoreMsg::Finding {
                session_id,
                finding,
            },
        }
    }
}

impl StoreControl for StoreWriterHandle {
    fn record(&self, rec: StoreRecord) -> bool {
        self.control(Self::record_msg(rec)).is_ok()
    }

    fn try_record(&self, rec: StoreRecord) -> bool {
        self.tx.try_send(Self::record_msg(rec)).is_ok()
    }

    fn flush(&self, timeout: Duration) -> bool {
        StoreWriterHandle::flush(self, timeout).is_ok()
    }
}

impl TelemetrySink for StoreWriterHandle {
    fn emit(&self, ev: TraceEvent) {
        match self.tx.try_send(StoreMsg::Trace(Box::new(ev))) {
            Ok(()) => {}
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

struct Worker {
    conn: Connection,
    config: WriterConfig,
    dropped: Arc<AtomicU64>,
    /// The first batch failure since the last flush was answered.
    failed: Option<String>,
}

fn warn(message: &str) {
    let _ = writeln!(std::io::stderr(), "aircurtain store: {message}");
}

impl Worker {
    fn run(mut self, rx: &Receiver<StoreMsg>) {
        let mut next_retention = Instant::now();
        loop {
            if let Some(policy) = self.config.retention
                && Instant::now() >= next_retention
            {
                self.retention(policy);
                next_retention = Instant::now() + RETENTION_EVERY;
            }
            let wait = if self.config.retention.is_some() {
                next_retention.saturating_duration_since(Instant::now())
            } else {
                RETENTION_EVERY
            };
            let first = match rx.recv_timeout(wait) {
                Ok(msg) => msg,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            let mut batch = vec![first];
            let deadline = Instant::now() + BATCH_WINDOW;
            let mut stop = matches!(batch.first(), Some(StoreMsg::Shutdown));
            while !stop && batch.len() < MAX_BATCH {
                match rx.recv_deadline(deadline) {
                    Ok(msg) => {
                        stop = matches!(msg, StoreMsg::Shutdown);
                        batch.push(msg);
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => break,
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                        stop = true;
                        break;
                    }
                }
            }
            self.commit(batch);
            if stop {
                return;
            }
        }
    }

    fn retention(&mut self, policy: RetentionPolicy) {
        if let Err(error) = retention::enforce(&self.conn, policy, now_us()) {
            warn(&format!("retention failed: {error}"));
        }
    }

    fn commit(&mut self, batch: Vec<StoreMsg>) {
        let mut flushes = Vec::new();
        let mut retentions = Vec::new();
        let mut work = Vec::with_capacity(batch.len());
        for msg in batch {
            match msg {
                StoreMsg::Flush(ack) => flushes.push(ack),
                StoreMsg::Retention(policy) => retentions.push(policy),
                StoreMsg::Shutdown => {}
                other => work.push(other),
            }
        }
        if !work.is_empty() {
            let traces = work
                .iter()
                .filter(|m| matches!(m, StoreMsg::Trace(_)))
                .count();
            if let Err(error) = self.write_batch(&work) {
                self.dropped.fetch_add(traces as u64, Ordering::Relaxed);
                let message = format!("dropped a batch of {} messages: {error}", work.len());
                warn(&message);
                self.failed.get_or_insert(message);
            }
        }
        for policy in retentions {
            self.retention(policy);
        }
        if !flushes.is_empty() {
            let result = self.failed.take().map_or(Ok(()), Err);
            for ack in flushes {
                let _ = ack.send(result.clone());
            }
        }
    }

    fn write_batch(&mut self, work: &[StoreMsg]) -> rusqlite::Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for msg in work {
            write_one(&tx, &self.config, msg)?;
        }
        tx.commit()
    }
}

/// A stored JSON text with secrets redacted (see [`Redactor::redact_bytes`]).
fn redact_json_text(redactor: &Redactor, text: Option<&str>) -> Option<String> {
    text.map(|text| String::from_utf8_lossy(&redactor.redact_bytes(text.as_bytes())).into_owned())
}

fn write_one(tx: &Transaction<'_>, config: &WriterConfig, msg: &StoreMsg) -> rusqlite::Result<()> {
    match msg {
        StoreMsg::Trace(ev) => insert_trace(tx, config, ev),
        StoreMsg::SessionUpsert(row) => upsert_session(tx, row),
        StoreMsg::SessionEnd {
            id,
            ended_at,
            exit_code,
        } => tx
            .execute(
                "UPDATE sessions SET ended_at = ?2, exit_code = ?3 WHERE id = ?1",
                (id, ended_at, exit_code),
            )
            .map(drop),
        StoreMsg::ServerLog {
            session_id,
            ts_us,
            line,
        } => {
            ensure_session(tx, session_id, *ts_us)?;
            let line = ac_engine::secrets::redact(line).unwrap_or_else(|| line.clone());
            tx.execute(
                "INSERT INTO server_logs (session_id, ts_us, line) VALUES (?1, ?2, ?3)",
                (session_id, ts_us, line),
            )
            .map(drop)
        }
        StoreMsg::Finding {
            session_id,
            finding,
        } => {
            ensure_session(tx, session_id, crate::now_us())?;
            insert_finding(tx, config, None, session_id, finding)
        }
        StoreMsg::CatalogSnapshot(row) => tx
            .execute(
                "INSERT INTO catalog_snapshots (server, kind, item, sha256, canonical, first_seen, last_seen) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
                 ON CONFLICT(server, kind, item, sha256) DO UPDATE SET last_seen = excluded.last_seen",
                (
                    &row.server,
                    &row.kind,
                    &row.item,
                    &row.sha256,
                    &row.canonical,
                    row.first_seen,
                    row.last_seen,
                ),
            )
            .map(drop),
        StoreMsg::HoldUpdate(row) => {
            ensure_session(tx, &row.session_id, now_us())?;
            // The held call's arguments (in `detail`) and the approver's edit get the same
            // redaction as recorded frames; the request that is forwarded keeps the real
            // values (it never passes through here).
            let detail = redact_json_text(&config.redactor, row.detail.as_deref());
            let edited_args = redact_json_text(&config.redactor, row.edited_args.as_deref());
            tx.execute(
                "INSERT INTO holds (id, frame_id, session_id, status, decided_by, decided_at, \
                 edited_args, created_at, expires_at, detail) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
                 ON CONFLICT(id) DO UPDATE SET status = excluded.status, decided_by = excluded.decided_by, \
                 decided_at = excluded.decided_at, edited_args = excluded.edited_args, \
                 frame_id = COALESCE(excluded.frame_id, holds.frame_id), \
                 created_at = COALESCE(excluded.created_at, holds.created_at), \
                 expires_at = COALESCE(excluded.expires_at, holds.expires_at), \
                 detail = COALESCE(excluded.detail, holds.detail)",
                (
                    &row.id,
                    row.frame_id,
                    &row.session_id,
                    &row.status,
                    &row.decided_by,
                    row.decided_at,
                    &edited_args,
                    row.created_at,
                    row.expires_at,
                    &detail,
                ),
            )
            .map(drop)
        }
        StoreMsg::BenchRun(row) => tx
            .execute(
                "INSERT OR REPLACE INTO bench_runs (id, suite, kind, git_sha, seed, n, k, config, summary, started_at, ended_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                rusqlite::params![
                    row.id, row.suite, row.kind, row.git_sha, row.seed, row.n, row.k, row.config,
                    row.summary, row.started_at, row.ended_at
                ],
            )
            .map(drop),
        StoreMsg::BenchTrial(row) => tx
            .execute(
                "INSERT INTO bench_trials (run_id, case_id, attempt, passed, outcome, latency_us, faults, failure, frame_ids) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                rusqlite::params![
                    row.run_id,
                    row.case_id,
                    row.attempt,
                    i64::from(row.passed),
                    row.outcome,
                    row.latency_us,
                    row.faults,
                    row.failure,
                    row.frame_ids
                ],
            )
            .map(drop),
        StoreMsg::Retention(_) | StoreMsg::Flush(_) | StoreMsg::Shutdown => Ok(()),
    }
}

fn upsert_session(tx: &Transaction<'_>, row: &SessionRow) -> rusqlite::Result<()> {
    // An upsert, not INSERT OR REPLACE: replacing would delete the row and cascade to
    // every frame already recorded for the session.
    tx.execute(
        "INSERT INTO sessions (id, name, mode, policy_mode, down_transport, up_transport, upstream, era, \
         protocol_version, client_info, server_info, pid, control_addr, control_token, unsafe_flags, \
         started_at, ended_at, exit_code) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18) \
         ON CONFLICT(id) DO UPDATE SET name = excluded.name, mode = excluded.mode, \
         policy_mode = excluded.policy_mode, down_transport = excluded.down_transport, \
         up_transport = excluded.up_transport, upstream = excluded.upstream, era = excluded.era, \
         protocol_version = excluded.protocol_version, client_info = excluded.client_info, \
         server_info = excluded.server_info, pid = excluded.pid, control_addr = excluded.control_addr, \
         control_token = excluded.control_token, unsafe_flags = excluded.unsafe_flags, \
         started_at = excluded.started_at, ended_at = excluded.ended_at, exit_code = excluded.exit_code",
        rusqlite::params![
            row.id,
            row.name,
            row.mode,
            row.policy_mode,
            row.down_transport,
            row.up_transport,
            row.upstream,
            row.era,
            row.protocol_version,
            row.client_info,
            row.server_info,
            row.pid,
            row.control_addr,
            row.control_token,
            row.unsafe_flags,
            row.started_at,
            row.ended_at,
            row.exit_code
        ],
    )
    .map(drop)
}

/// Frames may arrive before their session row (the upsert is a separate message); a
/// placeholder keeps the foreign key satisfied and is filled in by the upsert.
fn ensure_session(tx: &Transaction<'_>, id: &str, ts_us: i64) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO sessions (id, mode, policy_mode, started_at) \
         VALUES (?1, 'unknown', 'unknown', ?2)",
        (id, ts_us),
    )
    .map(drop)
}

/// The `direction` column value.
pub fn direction_str(dir: Direction) -> &'static str {
    match dir {
        Direction::HostToServer => "host_to_server",
        Direction::ServerToHost => "server_to_host",
    }
}

/// The `kind` column value.
pub fn kind_str(kind: &Kind) -> &'static str {
    match kind {
        Kind::Request => "request",
        Kind::Notification => "notification",
        Kind::Response => "response",
        Kind::ErrorResponse => "error_response",
        Kind::Batch => "batch",
        Kind::Invalid(_) => "invalid",
    }
}

/// The `status` column value.
pub fn status_str(status: FrameStatus) -> &'static str {
    match status {
        FrameStatus::Allowed => "allowed",
        FrameStatus::Mutated => "mutated",
        FrameStatus::Denied => "denied",
        FrameStatus::Held => "held",
        FrameStatus::Mocked => "mocked",
        FrameStatus::Synthetic => "synthetic",
        FrameStatus::Dropped => "dropped",
    }
}

/// The `origin` column value.
pub fn origin_str(origin: Origin) -> &'static str {
    match origin {
        Origin::Live => "live",
        Origin::Replay => "replay",
        Origin::Bench => "bench",
        Origin::Mock => "mock",
        Origin::Refresh => "refresh",
    }
}

fn enum_str<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// The longest prefix of `text` that fits in `max` bytes on a char boundary.
fn prefix(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).unwrap_or_default()
}

fn insert_trace(
    tx: &Transaction<'_>,
    config: &WriterConfig,
    ev: &TraceEvent,
) -> rusqlite::Result<()> {
    ensure_session(tx, &ev.session, ev.ts_us)?;
    let size = i64::try_from(ev.raw.len()).unwrap_or(i64::MAX);
    let mut raw = config.redactor.redact_bytes(&ev.raw);
    let mut truncated = raw.len() > config.payload_cap;
    raw.truncate(config.payload_cap);
    let final_ = ev.final_.as_ref().map(|bytes| {
        let mut redacted = config.redactor.redact_bytes(bytes);
        truncated |= redacted.len() > config.payload_cap;
        redacted.truncate(config.payload_cap);
        redacted
    });
    let kind = kind_str(&ev.kind);
    tx.execute(
        "INSERT INTO frames (session_id, seq, ts_us, direction, kind, method, rpc_id, name, status, \
         origin, latency_us, size, raw, final, headers) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, NULL)",
        rusqlite::params![
            &*ev.session,
            i64::try_from(ev.seq).unwrap_or(i64::MAX),
            ev.ts_us,
            direction_str(ev.dir),
            kind,
            ev.method,
            ev.rpc_id,
            ev.name,
            status_str(ev.status),
            origin_str(ev.origin),
            ev.latency_us,
            size,
            raw,
            final_
        ],
    )?;
    let frame_id = tx.last_insert_rowid();

    if matches!(ev.kind, Kind::Response | Kind::ErrorResponse)
        && let Some(hint) = &ev.pair_hint
    {
        let request: Option<i64> = tx
            .query_row(
                "SELECT id FROM frames WHERE session_id = ?1 AND rpc_id = ?2 AND kind = 'request' \
                 AND direction = ?3 AND id < ?4 ORDER BY id DESC LIMIT 1",
                (
                    &*ev.session,
                    hint,
                    direction_str(ev.dir.reverse()),
                    frame_id,
                ),
                |row| row.get(0),
            )
            .optional()?;
        if let Some(request) = request {
            tx.execute(
                "UPDATE frames SET pair_id = ?1 WHERE id = ?2",
                (request, frame_id),
            )?;
            tx.execute(
                "UPDATE frames SET pair_id = ?1 WHERE id = ?2",
                (frame_id, request),
            )?;
        }
    }

    let body = String::from_utf8_lossy(&raw);
    tx.execute(
        "INSERT INTO frames_fts (rowid, method, name, body) VALUES (?1, ?2, ?3, ?4)",
        (frame_id, &ev.method, &ev.name, prefix(&body, FTS_BODY_CAP)),
    )?;

    let mut findings: Vec<Finding> = ev.findings.clone();
    if truncated {
        findings.push(Finding::new(
            Layer::Internal,
            RULE_TRUNCATED,
            Severity::Info,
            Action::Annotated,
            format!(
                "payload of {size} bytes stored truncated to {} bytes",
                config.payload_cap
            ),
        ));
    }
    for finding in &findings {
        insert_finding(tx, config, Some(frame_id), &ev.session, finding)?;
    }
    Ok(())
}

fn insert_finding(
    tx: &Transaction<'_>,
    config: &WriterConfig,
    frame_id: Option<i64>,
    session_id: &str,
    finding: &Finding,
) -> rusqlite::Result<()> {
    let message =
        ac_engine::secrets::redact(&finding.message).unwrap_or_else(|| finding.message.clone());
    let detail = finding.detail.as_ref().map(|detail| {
        let mut detail = detail.clone();
        config.redactor.redact_value(&mut detail);
        detail.to_string()
    });
    tx.execute(
        "INSERT OR IGNORE INTO findings (id, frame_id, session_id, layer, rule, severity, action, message, detail) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        rusqlite::params![
            finding.id.to_string(),
            frame_id,
            session_id,
            finding.layer.as_str(),
            finding.rule.as_str(),
            enum_str(&finding.severity),
            enum_str(&finding.action),
            message,
            detail
        ],
    )
    .map(drop)
}
