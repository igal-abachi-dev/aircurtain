//! Where aircurtain keeps its data (plan §5): `%LOCALAPPDATA%\aircurtain\` on Windows.

use std::path::{Path, PathBuf};

/// Overrides the data directory (tests, portable setups).
pub const HOME_ENV: &str = "AIRCURTAIN_HOME";

/// The data directory: `$AIRCURTAIN_HOME`, else the platform's local data dir.
pub fn data_dir() -> PathBuf {
    if let Some(home) = std::env::var_os(HOME_ENV).filter(|h| !h.is_empty()) {
        return PathBuf::from(home);
    }
    directories::BaseDirs::new()
        .map(|base| base.data_local_dir().join("aircurtain"))
        .unwrap_or_else(|| PathBuf::from(".aircurtain"))
}

/// The trace database: `--db`, else `<data dir>/traces.db`.
pub fn db_path(flag: Option<&Path>) -> PathBuf {
    flag.map_or_else(|| data_dir().join("traces.db"), Path::to_path_buf)
}

/// The log directory.
pub fn logs_dir() -> PathBuf {
    data_dir().join("logs")
}
