//! Connection setup (plan §13): one writer per process, read-only readers.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};

use crate::{StoreError, migrate};

/// The busy timeout every connection uses: it absorbs cross-process writer contention.
pub const BUSY_TIMEOUT_MS: u32 = 5_000;

/// The default database: `%LOCALAPPDATA%\aircurtain\traces.db` on Windows,
/// `~/.local/share/aircurtain/traces.db` on Linux and
/// `~/Library/Application Support/aircurtain/traces.db` on macOS.
///
/// `directories::ProjectDirs` would nest this as `aircurtain\aircurtain\data`, so the
/// flat form is built from `BaseDirs` instead (as the backlog allows).
pub fn default_db_path() -> Option<PathBuf> {
    let base = directories::BaseDirs::new()?;
    Some(base.data_local_dir().join("aircurtain").join("traces.db"))
}

/// Opens (creating if needed) the writer connection, applies every pragma and runs the
/// migrations. `auto_vacuum` is set first, while the database still has no tables.
pub fn open_writer(path: &Path) -> Result<Connection, StoreError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|source| StoreError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let mut conn = Connection::open(path)?;
    let pages: i64 = conn.query_row("PRAGMA page_count", [], |row| row.get(0))?;
    if pages == 0 {
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
    }
    let mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(StoreError::NotWal(mode));
    }
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "busy_timeout", BUSY_TIMEOUT_MS)?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    migrate::run(&mut conn)?;
    Ok(conn)
}

/// Opens a read-only connection. The database must already exist (open a writer first).
pub fn open_reader(path: &Path) -> Result<Connection, StoreError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_URI;
    let conn = Connection::open_with_flags(path, flags)?;
    conn.pragma_update(None, "query_only", "ON")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "busy_timeout", BUSY_TIMEOUT_MS)?;
    Ok(conn)
}
