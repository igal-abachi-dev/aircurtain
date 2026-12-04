//! A small pool of read-only connections (plan §13: 4 readers).

use std::{
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

use rusqlite::Connection;

use crate::{StoreError, open_reader};

/// The default pool size.
pub const DEFAULT_READERS: usize = 4;

/// Read-only connections, checked out per call. Async callers wrap calls in
/// `tokio::task::spawn_blocking`.
#[derive(Debug)]
pub struct ReaderPool {
    path: PathBuf,
    idle: Mutex<Vec<Connection>>,
    max_idle: usize,
}

impl ReaderPool {
    /// Opens `size` readers on an existing database.
    pub fn open(path: &Path, size: usize) -> Result<Self, StoreError> {
        let idle = (0..size.max(1))
            .map(|_| open_reader(path))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            path: path.to_path_buf(),
            idle: Mutex::new(idle),
            max_idle: size.max(1),
        })
    }

    /// Runs `f` on a pooled reader. When all are busy a temporary one is opened.
    pub fn with_conn<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let pooled = self
            .idle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop();
        let conn = match pooled {
            Some(conn) => conn,
            None => open_reader(&self.path)?,
        };
        let result = f(&conn);
        let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        if idle.len() < self.max_idle {
            idle.push(conn);
        }
        result
    }
}
