//! Schema and connection pragmas (plan §13).

use ac_store::{open_reader, open_writer};
use rusqlite::Connection;

fn fresh() -> (tempfile::TempDir, std::path::PathBuf, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("traces.db");
    let conn = open_writer(&path).unwrap();
    (dir, path, conn)
}

fn pragma<T: rusqlite::types::FromSql>(conn: &Connection, name: &str) -> T {
    conn.query_row(&format!("PRAGMA {name}"), [], |row| row.get(0))
        .unwrap()
}

#[test]
fn migrations_create_strict_tables() {
    let (_dir, path, conn) = fresh();
    let mut stmt = conn
        .prepare("SELECT name, sql FROM sqlite_schema WHERE type = 'table' AND sql IS NOT NULL")
        .unwrap();
    let tables: Vec<(String, String)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    drop(stmt);
    let names: Vec<&str> = tables.iter().map(|(n, _)| n.as_str()).collect();
    for expected in [
        "sessions",
        "frames",
        "frames_fts",
        "findings",
        "catalog_snapshots",
        "holds",
        "server_logs",
        "bench_runs",
        "bench_trials",
        "schema_migrations",
    ] {
        assert!(names.contains(&expected), "missing {expected}: {names:?}");
    }
    for (name, sql) in &tables {
        // FTS5 shadow tables (frames_fts_*) are created by SQLite itself.
        if name == "frames_fts" || name.starts_with("frames_fts_") {
            continue;
        }
        assert!(
            sql.trim_end().ends_with("STRICT"),
            "{name} is not STRICT: {sql}"
        );
    }
    let version: i64 = conn
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(version, ac_store::migrate::MIGRATIONS.len() as i64);
    // Re-opening doesn't re-run any migration.
    drop(conn);
    let conn = open_writer(&path).unwrap();
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM schema_migrations", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, ac_store::migrate::MIGRATIONS.len() as i64);
}

#[test]
fn foreign_keys_on_for_writer_and_reader() {
    let (_dir, path, conn) = fresh();
    assert_eq!(pragma::<i64>(&conn, "foreign_keys"), 1);
    let reader = open_reader(&path).unwrap();
    assert_eq!(pragma::<i64>(&reader, "foreign_keys"), 1);
    // Enforced: a frame for a missing session is rejected.
    let err = conn.execute(
        "INSERT INTO frames (session_id, seq, ts_us, direction, kind, status, origin, size, raw) \
         VALUES ('nope', 1, 0, 'host_to_server', 'request', 'allowed', 'live', 0, x'')",
        [],
    );
    assert!(err.is_err());
}

#[test]
fn reader_cannot_write() {
    let (_dir, path, _conn) = fresh();
    let reader = open_reader(&path).unwrap();
    assert_eq!(pragma::<i64>(&reader, "query_only"), 1);
    let err = reader.execute(
        "INSERT INTO sessions (id, mode, policy_mode, started_at) VALUES ('s', 'wrap', 'dev', 0)",
        [],
    );
    assert!(err.is_err());
}

#[test]
fn fts5_available() {
    let (_dir, _path, conn) = fresh();
    conn.execute(
        "INSERT INTO frames_fts (rowid, method, name, body) VALUES (1, 'tools/call', 'query', 'select secret_table')",
        [],
    )
    .unwrap();
    let hit: i64 = conn
        .query_row(
            "SELECT rowid FROM frames_fts WHERE frames_fts MATCH '\"secret_table\"'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(hit, 1);
    conn.execute("DELETE FROM frames_fts WHERE rowid = 1", [])
        .unwrap();
}

#[test]
fn sqlite_supports_contentless_delete() {
    let version = rusqlite::version_number();
    assert!(
        version >= 3_043_000,
        "SQLite {} is older than 3.43",
        rusqlite::version()
    );
}

#[test]
fn pragmas_match_plan() {
    let (_dir, _path, conn) = fresh();
    assert_eq!(pragma::<String>(&conn, "journal_mode"), "wal");
    assert_eq!(pragma::<i64>(&conn, "synchronous"), 1);
    assert_eq!(pragma::<i64>(&conn, "auto_vacuum"), 2);
    assert_eq!(pragma::<i64>(&conn, "busy_timeout"), 5_000);
    assert_eq!(pragma::<i64>(&conn, "temp_store"), 2);
}

#[test]
fn default_db_path_is_flat() {
    let path = ac_store::default_db_path().unwrap();
    assert_eq!(path.file_name().unwrap(), "traces.db");
    assert_eq!(path.parent().unwrap().file_name().unwrap(), "aircurtain");
}
