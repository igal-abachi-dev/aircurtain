//! Retention (plan §13): 7 days or 1 GiB, whichever comes first.

use std::time::Duration;

use rusqlite::{Connection, OptionalExtension as _};

/// Limits on what is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetentionPolicy {
    /// Keep the database's used size under this.
    pub max_bytes: u64,
    /// Delete ended sessions older than this.
    pub max_age: Duration,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            max_bytes: 1 << 30,
            max_age: Duration::from_secs(7 * 24 * 60 * 60),
        }
    }
}

/// What a retention pass did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RetentionReport {
    /// Sessions deleted for age.
    pub aged_out: usize,
    /// Sessions deleted for size.
    pub evicted: usize,
}

/// Deletes one session and everything that cascades from it. FTS rows aren't linked by
/// a foreign key (the index is contentless), so they are deleted explicitly first.
pub fn delete_session(conn: &Connection, id: &str) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM frames_fts WHERE rowid IN (SELECT id FROM frames WHERE session_id = ?1)",
        [id],
    )?;
    conn.execute("DELETE FROM sessions WHERE id = ?1", [id])?;
    Ok(())
}

/// Bytes in use: pages minus free pages, times the page size.
pub fn used_bytes(conn: &Connection) -> rusqlite::Result<u64> {
    let pages: i64 = conn.query_row("PRAGMA page_count", [], |r| r.get(0))?;
    let free: i64 = conn.query_row("PRAGMA freelist_count", [], |r| r.get(0))?;
    let size: i64 = conn.query_row("PRAGMA page_size", [], |r| r.get(0))?;
    Ok(u64::try_from((pages - free).max(0) * size).unwrap_or(0))
}

/// Applies `policy` at time `now_us`. Only **ended** sessions are ever deleted: live
/// sessions are never cut from under a running proxy. Uses free-page-aware sizes so a
/// deletion counts before the vacuum runs.
pub fn enforce(
    conn: &Connection,
    policy: RetentionPolicy,
    now_us: i64,
) -> rusqlite::Result<RetentionReport> {
    let mut report = RetentionReport::default();
    let cutoff =
        now_us.saturating_sub(i64::try_from(policy.max_age.as_micros()).unwrap_or(i64::MAX));
    let old: Vec<String> = {
        let mut stmt =
            conn.prepare("SELECT id FROM sessions WHERE ended_at IS NOT NULL AND ended_at < ?1")?;
        let rows = stmt.query_map([cutoff], |r| r.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    for id in &old {
        delete_session(conn, id)?;
        report.aged_out += 1;
    }
    while used_bytes(conn)? > policy.max_bytes {
        let oldest: Option<String> = conn
            .query_row(
                "SELECT id FROM sessions WHERE ended_at IS NOT NULL ORDER BY started_at ASC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let Some(id) = oldest else { break };
        delete_session(conn, &id)?;
        report.evicted += 1;
    }
    conn.execute_batch("PRAGMA incremental_vacuum;")?;
    Ok(report)
}
