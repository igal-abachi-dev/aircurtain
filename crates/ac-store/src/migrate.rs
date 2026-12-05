//! Schema migrations: numbered SQL files applied in order, each recorded in
//! `schema_migrations`, all pending ones in one transaction.

use rusqlite::{Connection, TransactionBehavior};

use crate::{StoreError, now_us};

/// Every migration, in order: `(version, sql)`.
pub const MIGRATIONS: &[(i64, &str)] = &[
    (1, include_str!("../migrations/0001_init.sql")),
    (2, include_str!("../migrations/0002_findings_frame.sql")),
    (3, include_str!("../migrations/0003_holds_detail.sql")),
];

/// Applies the pending migrations. Returns the resulting schema version.
pub fn run(conn: &mut Connection) -> Result<i64, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations \
         (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL) STRICT;",
    )?;
    let current: i64 = tx.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |row| row.get(0),
    )?;
    let mut version = current;
    for (number, sql) in MIGRATIONS.iter().filter(|(n, _)| *n > current) {
        tx.execute_batch(sql)?;
        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
            (number, now_us()),
        )?;
        version = *number;
    }
    tx.commit()?;
    Ok(version)
}
