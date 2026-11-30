//! \[DESIGN\] The room STORAGE.MAX_BYTES leaves a database's files
//! (RULES.md D1480, D1482). A change is admitted while the bytes its files
//! hold (`meter.rs`), with what it is about to write and the reserve its
//! checkpoints need, stay within the limit. A limit of 0 is none, and a
//! database opened from no directory holds no file the limit counts.
//!
//! The reserve is what a checkpoint, the collection of garbage and the
//! truncation of the log may write before they free anything, derived
//! from the steps of a checkpoint (`db/checkpoint.rs`).
//!
//! * Its capture puts in the sealed side file at most every page the
//!   buffer pool holds, STORAGE.POOL_BYTES, beside what the side files
//!   hold already.
//! * Its commit copies that batch into the data file, which grows by at
//!   most as much, before the side file is removed. So the side files and
//!   the pool count twice.
//! * Its image is recorded in the catalog, and a compaction writes the
//!   catalog's last image to a file of its own before the old goes, at
//!   most what the catalog's files hold now.
//! * Its record, and the index entries owed that it logs, may begin a new
//!   segment of the log, of at most LOG.SEGMENT_BYTES.
//!
//! So the reserve is twice the side files and the pool, and the catalog
//! and a segment. Every pass of collection and maintenance runs under a
//! checkpoint's turn or between them, so the one reserve serves them all.
//!
//! The free pages of the data file are taken from what its files hold, as
//! the pager reuses them before it grows the file (RULES.md D1122). They
//! are looked at only once the bytes alone would pass the limit.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use super::Registry;
use super::meter::Part;
use crate::disk::buffer::{BufferPool, FileId};
use crate::error::{Code, Result, SqlError, SqlState};

/// How many times a checkpoint may hold the staged pages, the side files'
/// and the pool's, once in the sealed side file and once more as its
/// commit copies them into the data file before the side file goes.
const STAGED_COPIES: u64 = 2;

/// \[DESIGN\] The limit and what the reserve is derived from, as the
/// settings now give them (`Database::apply_settings`).
#[derive(Default)]
pub(super) struct Room {
    /// STORAGE.MAX_BYTES; 0 for none.
    max: AtomicU64,
    /// STORAGE.POOL_BYTES.
    pool: AtomicU64,
    /// LOG.SEGMENT_BYTES.
    segment: AtomicU64,
    /// The buffer pool of the data file, and the file in it, once opened.
    data: RwLock<Option<(Arc<BufferPool>, FileId)>>,
}

impl Room {
    /// The bytes of the data file's free pages, which it fills before it
    /// grows.
    fn free_bytes(&self) -> u64 {
        let data = self.data.read().unwrap_or_else(PoisonError::into_inner).clone();
        let Some((pool, file)) = data else { return 0 };
        let (Ok((pages, page_size)), Ok(in_use)) = (pool.page_count(file), pool.pages_in_use(file)) else { return 0 };
        pages.saturating_sub(in_use).saturating_mul(u64::try_from(page_size).unwrap_or(u64::MAX))
    }
}

impl Registry {
    /// \[DESIGN\] Takes `max` as STORAGE.MAX_BYTES, 0 for none, and `pool`
    /// and `segment` as STORAGE.POOL_BYTES and LOG.SEGMENT_BYTES, of which
    /// the reserve is derived (RULES.md D1482).
    pub(crate) fn set_room(&self, max: u64, pool: u64, segment: u64) {
        self.room.max.store(max, Ordering::Release);
        self.room.pool.store(pool, Ordering::Release);
        self.room.segment.store(segment, Ordering::Release);
    }

    /// Takes `data`, the buffer pool of the data file and the file in it,
    /// as the one whose free pages are reused before it grows.
    pub(crate) fn hold_data(&self, data: Option<(Arc<BufferPool>, FileId)>) {
        *self.room.data.write().unwrap_or_else(PoisonError::into_inner) = data;
    }

    /// \[DESIGN\] The bytes kept for checkpoints, collection and the
    /// truncation of the log (RULES.md D1482), as `room.rs` derives them.
    pub(crate) fn reserve(&self) -> u64 {
        let staged = self.meter.of(Part::Shadow).saturating_add(self.room.pool.load(Ordering::Acquire));
        staged
            .saturating_mul(STAGED_COPIES)
            .saturating_add(self.meter.of(Part::Catalog))
            .saturating_add(self.room.segment.load(Ordering::Acquire))
    }

    /// \[DESIGN\] Admits a change about to write `extra` bytes more, as
    /// STORAGE.MAX_BYTES and the reserve leave room for it (RULES.md D1480,
    /// D1482).
    ///
    /// # Errors
    ///
    /// SQLCODE -918, SQLSTATE 53100, if they do not.
    pub(crate) fn admit_bytes(&self, extra: u64) -> Result<()> {
        let max = self.room.max.load(Ordering::Acquire);
        if max == 0 || !self.meter.rooted() {
            return Ok(());
        }
        let (used, reserve) = (self.meter.total().saturating_add(extra), self.reserve());
        if used.saturating_add(reserve) <= max || used.saturating_sub(self.room.free_bytes()).saturating_add(reserve) <= max {
            return Ok(());
        }
        Err(full())
    }
}

/// \[DESIGN\] The refusal of a change past STORAGE.MAX_BYTES. Class 53 begins
/// with a digit the standard leaves to the implementation [ISO/IEC
/// 9075-2:2023 §24.1, IC018], and 53100 is its subclass of a full disk.
fn full() -> SqlError {
    let why = "the change would leave the database's files past STORAGE.MAX_BYTES, with the room its checkpoints keep";
    SqlError::new(Code::Resources, format!("[DESIGN] RULES.md D1482: {why}")).with_state(SqlState::DISK_FULL)
}
