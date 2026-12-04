//! `DbTail` (plan §4.6 "Live feed"): a cross-process live feed by row-id cursor. Every
//! `wrap` process writes to the same database; the hub tails it.

use std::sync::Arc;

use crate::{StoreError, read::Store, rows::FrameRow};

/// Polls for frames newer than a cursor.
#[derive(Clone, Debug)]
pub struct DbTail {
    store: Arc<Store>,
}

impl DbTail {
    /// A tail over `store`.
    pub fn new(store: Arc<Store>) -> Self {
        Self { store }
    }

    /// Frames with `id > since_id`, ascending, at most `limit`.
    pub fn poll(&self, since_id: i64, limit: usize) -> Result<Vec<FrameRow>, StoreError> {
        self.store.frames_since(since_id, limit)
    }
}
