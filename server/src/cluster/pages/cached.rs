//! \[EXTENSION\] The caches of a page node's ranges' stores (RULES.md
//! D3920). Each range's database reads its store through a cache of its
//! own. Together they hold the node's STORAGE.CACHE_BYTES, shared evenly
//! among the ranges kept, each share reserved of the node's memory
//! budget. So the node's caches grow with neither its ranges nor its
//! range count, and its budget counts them. As ranges are taken on or let
//! go, or the setting changes, each range's cache takes its new share
//! within a tick. A share is never less than one chunk of a file, which a
//! read holds at once.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::disk::store::{CHUNK_BYTES, StoreFileSystem, StoreOptions};
use turborel::error::Result;

use super::{Open, Ranges};
use crate::settings;

/// \[DESIGN\] The setting whose bytes a page node's ranges' caches share.
pub(in crate::cluster) const CACHE_BYTES: &str = "STORAGE.CACHE_BYTES";

impl Ranges {
    /// \[DESIGN\] The bytes of each range's cache: the node's
    /// STORAGE.CACHE_BYTES, or the configuration's before the node runs,
    /// shared evenly among the ranges kept, one chunk at least.
    pub(super) fn cache_share(&self) -> usize {
        let total = self.node.get().map_or(self.config.cache_bytes, |db| settings::count(db, CACHE_BYTES));
        let ranges = self.kept.lock().unwrap_or_else(std::sync::PoisonError::into_inner).len();
        total.checked_div(ranges.max(1)).unwrap_or(total).max(CHUNK_BYTES)
    }

    /// The file system of the store, its local files in memory, its cache
    /// a range's share, reserved of the node's budget once it runs.
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if the node's budget has no room for the cache.
    pub(super) fn store_fs(&self) -> Result<Arc<dyn FileSystem>> {
        let local: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
        let budget = self.node.get().map(turborel::db::Database::memory_budget).transpose()?;
        let options = StoreOptions { cache_bytes: self.cache_share(), local, budget };
        Ok(Arc::new(StoreFileSystem::new(Arc::clone(&self.store), options)?))
    }

    /// \[DESIGN\] Moves `open`'s cache to its share now, if that changed.
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if the node's budget cannot grant a growth, which
    /// leaves the cache as it was, to be tried again at the next step.
    pub(super) fn recache(&self, open: &Open) -> Result<()> {
        let share = self.cache_share();
        if open.cache.load(Ordering::Acquire) != share {
            open.fs.resize_cache(Some(share))?;
            open.cache.store(share, Ordering::Release);
        }
        Ok(())
    }
}
