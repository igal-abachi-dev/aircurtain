//! The read API (plan §7.4, §12.2).

use std::path::Path;

use rusqlite::{Connection, OptionalExtension as _, Row, ToSql};

use crate::{
    StoreError,
    pool::{DEFAULT_READERS, ReaderPool},
    rows::{BenchRunRow, BenchTrialRow, FindingRow, FrameRow, HoldRow, SessionRow, SnapshotRow},
};

/// The most rows one page may hold.
pub const MAX_PAGE: usize = 500;

/// Which sessions to list.
#[derive(Clone, Debug, Default)]
pub struct SessionQuery {
    /// Only sessions that haven't ended.
    pub live_only: bool,
    /// At most this many (default 100).
    pub limit: Option<usize>,
}

/// Which frames to list. Every filter is optional.
#[derive(Clone, Debug, Default)]
pub struct FrameQuery {
    /// One session.
    pub session: Option<String>,
    /// Full-text search over method, name and the redacted body.
    pub text: Option<String>,
    /// Exact method.
    pub method: Option<String>,
    /// Exact tool, prompt or URI.
    pub name: Option<String>,
    /// Exact status.
    pub status: Option<String>,
    /// Only ids below this (the paging cursor).
    pub before_id: Option<i64>,
    /// Page size, capped at [`MAX_PAGE`] (default 100).
    pub limit: Option<usize>,
}

/// One page, newest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page<T> {
    /// The rows.
    pub items: Vec<T>,
    /// Pass as `before_id` for the next page; `None` on the last page.
    pub next_before: Option<i64>,
}

/// One frame with its payloads, its pair and its findings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameDetail {
    /// The listing columns.
    pub row: FrameRow,
    /// The redacted (possibly truncated) ingress bytes.
    pub raw: Vec<u8>,
    /// The redacted bytes actually sent, when they differed.
    pub final_: Option<Vec<u8>>,
    /// The linked request or response.
    pub pair: Option<FrameRow>,
    /// Findings, in insertion order.
    pub findings: Vec<FindingRow>,
}

/// Turns user text into a safe FTS5 MATCH expression: each whitespace-separated token is
/// quoted (inner `"` doubled), so no FTS operator or syntax from the user survives.
/// Returns `None` for blank input.
pub fn fts_query(text: &str) -> Option<String> {
    let tokens: Vec<String> = text
        .split_whitespace()
        .map(|token| format!("\"{}\"", token.replace('"', "\"\"")))
        .collect();
    (!tokens.is_empty()).then(|| tokens.join(" "))
}

const FRAME_COLUMNS: &str = "id, session_id, seq, ts_us, direction, kind, method, rpc_id, name, status, \
     origin, pair_id, latency_us, size";

fn frame_row(row: &Row<'_>) -> rusqlite::Result<FrameRow> {
    Ok(FrameRow {
        id: row.get(0)?,
        session_id: row.get(1)?,
        seq: row.get(2)?,
        ts_us: row.get(3)?,
        direction: row.get(4)?,
        kind: row.get(5)?,
        method: row.get(6)?,
        rpc_id: row.get(7)?,
        name: row.get(8)?,
        status: row.get(9)?,
        origin: row.get(10)?,
        pair_id: row.get(11)?,
        latency_us: row.get(12)?,
        size: row.get(13)?,
    })
}

fn session_row(row: &Row<'_>) -> rusqlite::Result<SessionRow> {
    Ok(SessionRow {
        id: row.get(0)?,
        name: row.get(1)?,
        mode: row.get(2)?,
        policy_mode: row.get(3)?,
        down_transport: row.get(4)?,
        up_transport: row.get(5)?,
        upstream: row.get(6)?,
        era: row.get(7)?,
        protocol_version: row.get(8)?,
        client_info: row.get(9)?,
        server_info: row.get(10)?,
        pid: row.get(11)?,
        control_addr: row.get(12)?,
        control_token: row.get(13)?,
        unsafe_flags: row.get(14)?,
        started_at: row.get(15)?,
        ended_at: row.get(16)?,
        exit_code: row.get(17)?,
    })
}

const SESSION_COLUMNS: &str = "id, name, mode, policy_mode, down_transport, up_transport, upstream, era, \
     protocol_version, client_info, server_info, pid, control_addr, control_token, unsafe_flags, \
     started_at, ended_at, exit_code";

/// Frames with `id > since_id`, ascending (the cross-process live tail).
pub fn frames_since(
    conn: &Connection,
    since_id: i64,
    limit: usize,
) -> rusqlite::Result<Vec<FrameRow>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {FRAME_COLUMNS} FROM frames WHERE id > ?1 ORDER BY id ASC LIMIT ?2"
    ))?;
    let rows = stmt.query_map(
        (since_id, i64::try_from(limit).unwrap_or(i64::MAX)),
        frame_row,
    )?;
    rows.collect()
}

/// Queries over a reader pool.
#[derive(Debug)]
pub struct Store {
    pool: ReaderPool,
}

impl Store {
    /// Opens the default-sized reader pool on an existing database.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        Ok(Self {
            pool: ReaderPool::open(path, DEFAULT_READERS)?,
        })
    }

    /// The pool, for custom queries.
    pub fn pool(&self) -> &ReaderPool {
        &self.pool
    }

    /// Sessions, newest first.
    pub fn sessions(&self, query: &SessionQuery) -> Result<Vec<SessionRow>, StoreError> {
        let limit = i64::try_from(query.limit.unwrap_or(100)).unwrap_or(100);
        let filter = if query.live_only {
            "WHERE ended_at IS NULL"
        } else {
            ""
        };
        self.pool.with_conn(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {SESSION_COLUMNS} FROM sessions {filter} ORDER BY started_at DESC LIMIT ?1"
            ))?;
            let rows = stmt.query_map([limit], session_row)?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// Pending holds of live sessions, oldest first (plan §12.2 approvals).
    pub fn pending_holds(&self) -> Result<Vec<HoldRow>, StoreError> {
        self.pool.with_conn(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {HOLD_COLUMNS} FROM holds h JOIN sessions s ON s.id = h.session_id \
                 WHERE h.status = 'pending' AND s.ended_at IS NULL ORDER BY h.created_at, h.id"
            ))?;
            let rows = stmt.query_map([], hold_row)?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// Holds whose status changed after they were pending, newest decisions first, at
    /// most `limit`.
    pub fn holds(&self, limit: usize) -> Result<Vec<HoldRow>, StoreError> {
        self.pool.with_conn(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {HOLD_COLUMNS} FROM holds h ORDER BY h.created_at DESC, h.id DESC LIMIT ?1"
            ))?;
            let rows = stmt.query_map([i64::try_from(limit).unwrap_or(i64::MAX)], hold_row)?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// One hold.
    pub fn hold(&self, id: &str) -> Result<Option<HoldRow>, StoreError> {
        self.pool.with_conn(|conn| {
            Ok(conn
                .query_row(
                    &format!("SELECT {HOLD_COLUMNS} FROM holds h WHERE h.id = ?1"),
                    [id],
                    hold_row,
                )
                .optional()?)
        })
    }

    /// Bench runs, newest first, at most `limit`.
    pub fn bench_runs(&self, limit: usize) -> Result<Vec<BenchRunRow>, StoreError> {
        self.pool.with_conn(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {BENCH_RUN_COLUMNS} FROM bench_runs ORDER BY started_at DESC, id DESC LIMIT ?1"
            ))?;
            let rows = stmt.query_map([i64::try_from(limit).unwrap_or(i64::MAX)], bench_run_row)?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// One bench run.
    pub fn bench_run(&self, id: &str) -> Result<Option<BenchRunRow>, StoreError> {
        self.pool.with_conn(|conn| {
            Ok(conn
                .query_row(
                    &format!("SELECT {BENCH_RUN_COLUMNS} FROM bench_runs WHERE id = ?1"),
                    [id],
                    bench_run_row,
                )
                .optional()?)
        })
    }

    /// A run's trials, by case then attempt.
    pub fn bench_trials(&self, run_id: &str) -> Result<Vec<BenchTrialRow>, StoreError> {
        self.pool.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT run_id, case_id, attempt, passed, outcome, latency_us, faults, failure,                  frame_ids FROM bench_trials WHERE run_id = ?1 ORDER BY id",
            )?;
            let rows = stmt.query_map([run_id], |r| {
                Ok(BenchTrialRow {
                    run_id: r.get(0)?,
                    case_id: r.get(1)?,
                    attempt: r.get(2)?,
                    passed: r.get(3)?,
                    outcome: r.get(4)?,
                    latency_us: r.get(5)?,
                    faults: r.get(6)?,
                    failure: r.get(7)?,
                    frame_ids: r.get(8)?,
                })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// One session.
    pub fn session(&self, id: &str) -> Result<Option<SessionRow>, StoreError> {
        self.pool.with_conn(|conn| {
            Ok(conn
                .query_row(
                    &format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE id = ?1"),
                    [id],
                    session_row,
                )
                .optional()?)
        })
    }

    /// A page of frames, newest first. The cursor is the last id of the page, so pages
    /// stay stable while new frames arrive.
    pub fn frames(&self, query: &FrameQuery) -> Result<Page<FrameRow>, StoreError> {
        let limit = query.limit.unwrap_or(100).clamp(1, MAX_PAGE);
        let mut clauses: Vec<&str> = Vec::new();
        let mut params: Vec<Box<dyn ToSql>> = Vec::new();
        let mut filter = |clause: &'static str, value: Option<Box<dyn ToSql>>| {
            if let Some(value) = value {
                clauses.push(clause);
                params.push(value);
            }
        };
        filter(
            "session_id = ?",
            query.session.clone().map(|v| Box::new(v) as _),
        );
        filter("method = ?", query.method.clone().map(|v| Box::new(v) as _));
        filter("name = ?", query.name.clone().map(|v| Box::new(v) as _));
        filter("status = ?", query.status.clone().map(|v| Box::new(v) as _));
        filter("id < ?", query.before_id.map(|v| Box::new(v) as _));
        filter(
            "id IN (SELECT rowid FROM frames_fts WHERE frames_fts MATCH ?)",
            query
                .text
                .as_deref()
                .and_then(fts_query)
                .map(|v| Box::new(v) as _),
        );
        let condition = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };
        params.push(Box::new(i64::try_from(limit).unwrap_or(100) + 1));
        let sql =
            format!("SELECT {FRAME_COLUMNS} FROM frames {condition} ORDER BY id DESC LIMIT ?");
        self.pool.with_conn(|conn| {
            let mut stmt = conn.prepare(&sql)?;
            let refs: Vec<&dyn ToSql> = params.iter().map(AsRef::as_ref).collect();
            let mut items: Vec<FrameRow> = stmt
                .query_map(refs.as_slice(), frame_row)?
                .collect::<Result<_, _>>()?;
            let more = items.len() > limit;
            items.truncate(limit);
            let next_before = if more {
                items.last().map(|r| r.id)
            } else {
                None
            };
            Ok(Page { items, next_before })
        })
    }

    /// One frame with payloads, pair and findings.
    pub fn frame(&self, id: i64) -> Result<Option<FrameDetail>, StoreError> {
        self.pool.with_conn(|conn| {
            let found = conn
                .query_row(
                    &format!("SELECT {FRAME_COLUMNS}, raw, final FROM frames WHERE id = ?1"),
                    [id],
                    |row| {
                        Ok((
                            frame_row(row)?,
                            row.get::<_, Vec<u8>>(14)?,
                            row.get::<_, Option<Vec<u8>>>(15)?,
                        ))
                    },
                )
                .optional()?;
            let Some((row, raw, final_)) = found else {
                return Ok(None);
            };
            let pair = match row.pair_id {
                Some(pair_id) => conn
                    .query_row(
                        &format!("SELECT {FRAME_COLUMNS} FROM frames WHERE id = ?1"),
                        [pair_id],
                        frame_row,
                    )
                    .optional()?,
                None => None,
            };
            let mut stmt = conn.prepare(
                "SELECT id, frame_id, session_id, layer, rule, severity, action, message, detail \
                 FROM findings WHERE frame_id = ?1 ORDER BY rowid",
            )?;
            let findings = stmt
                .query_map([id], |r| {
                    Ok(FindingRow {
                        id: r.get(0)?,
                        frame_id: r.get(1)?,
                        session_id: r.get(2)?,
                        layer: r.get(3)?,
                        rule: r.get(4)?,
                        severity: r.get(5)?,
                        action: r.get(6)?,
                        message: r.get(7)?,
                        detail: r.get(8)?,
                    })
                })?
                .collect::<Result<_, _>>()?;
            Ok(Some(FrameDetail {
                row,
                raw,
                final_,
                pair,
                findings,
            }))
        })
    }

    /// The most recently seen definition of every catalog item (of `server`, or of every
    /// server), ordered by server, kind and item: the default source of `aircurtain lock`.
    pub fn latest_snapshots(&self, server: Option<&str>) -> Result<Vec<SnapshotRow>, StoreError> {
        self.pool.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT server, kind, item, sha256, canonical, first_seen, last_seen \
                 FROM catalog_snapshots s \
                 WHERE (?1 IS NULL OR server = ?1) AND id = ( \
                   SELECT id FROM catalog_snapshots t \
                   WHERE t.server = s.server AND t.kind = s.kind AND t.item = s.item \
                   ORDER BY t.last_seen DESC, t.id DESC LIMIT 1) \
                 ORDER BY server, kind, item",
            )?;
            let rows = stmt.query_map((server,), |r| {
                Ok(SnapshotRow {
                    server: r.get(0)?,
                    kind: r.get(1)?,
                    item: r.get(2)?,
                    sha256: r.get(3)?,
                    canonical: r.get(4)?,
                    first_seen: r.get(5)?,
                    last_seen: r.get(6)?,
                })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// Every recorded version of one catalog item, oldest first.
    pub fn catalog_history(
        &self,
        server: &str,
        kind: &str,
        item: &str,
    ) -> Result<Vec<SnapshotRow>, StoreError> {
        self.pool.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT server, kind, item, sha256, canonical, first_seen, last_seen FROM catalog_snapshots \
                 WHERE server = ?1 AND kind = ?2 AND item = ?3 ORDER BY first_seen, id",
            )?;
            let rows = stmt.query_map((server, kind, item), |r| {
                Ok(SnapshotRow {
                    server: r.get(0)?,
                    kind: r.get(1)?,
                    item: r.get(2)?,
                    sha256: r.get(3)?,
                    canonical: r.get(4)?,
                    first_seen: r.get(5)?,
                    last_seen: r.get(6)?,
                })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// Findings of frames with `after < frame_id <= upto`, in insertion order (the live
    /// feed's companion to [`Store::frames_since`]).
    pub fn findings_between(&self, after: i64, upto: i64) -> Result<Vec<FindingRow>, StoreError> {
        self.pool.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, frame_id, session_id, layer, rule, severity, action, message, detail \
                 FROM findings WHERE frame_id > ?1 AND frame_id <= ?2 ORDER BY frame_id, rowid",
            )?;
            let rows = stmt.query_map([after, upto], |r| {
                Ok(FindingRow {
                    id: r.get(0)?,
                    frame_id: r.get(1)?,
                    session_id: r.get(2)?,
                    layer: r.get(3)?,
                    rule: r.get(4)?,
                    severity: r.get(5)?,
                    action: r.get(6)?,
                    message: r.get(7)?,
                    detail: r.get(8)?,
                })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// Frames with `id > since_id`, ascending.
    pub fn frames_since(&self, since_id: i64, limit: usize) -> Result<Vec<FrameRow>, StoreError> {
        self.pool
            .with_conn(|conn| Ok(frames_since(conn, since_id, limit)?))
    }

    /// The highest frame id (0 when empty), for starting a tail at "now".
    pub fn max_frame_id(&self) -> Result<i64, StoreError> {
        self.pool.with_conn(|conn| {
            Ok(conn.query_row("SELECT COALESCE(MAX(id), 0) FROM frames", [], |r| r.get(0))?)
        })
    }
}

const BENCH_RUN_COLUMNS: &str =
    "id, suite, kind, git_sha, seed, n, k, config, summary, started_at, ended_at";

fn bench_run_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<BenchRunRow> {
    Ok(BenchRunRow {
        id: r.get(0)?,
        suite: r.get(1)?,
        kind: r.get(2)?,
        git_sha: r.get(3)?,
        seed: r.get(4)?,
        n: r.get(5)?,
        k: r.get(6)?,
        config: r.get(7)?,
        summary: r.get(8)?,
        started_at: r.get(9)?,
        ended_at: r.get(10)?,
    })
}

const HOLD_COLUMNS: &str = "h.id, h.frame_id, h.session_id, h.status, h.decided_by, h.decided_at, \
     h.edited_args, h.created_at, h.expires_at, h.detail";

fn hold_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<HoldRow> {
    Ok(HoldRow {
        id: r.get(0)?,
        frame_id: r.get(1)?,
        session_id: r.get(2)?,
        status: r.get(3)?,
        decided_by: r.get(4)?,
        decided_at: r.get(5)?,
        edited_args: r.get(6)?,
        created_at: r.get(7)?,
        expires_at: r.get(8)?,
        detail: r.get(9)?,
    })
}
