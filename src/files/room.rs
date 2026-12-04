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
//!
//! The reserve also bounds what a change writes past the limit between
//! two of its admissions, as a statement that may add is admitted as it
//! begins and again at each record its transaction holds, for every byte
//! it holds (`txn/pending.rs`).
//!
//! * The log. A run of records written before the commit is admitted for
//!   its bytes before it is written, and so is the commit, and a
//!   checkpoint writes only records already admitted. The log so writes
//!   nothing unadmitted but a new segment begun, of at most
//!   LOG.SEGMENT_BYTES.
//! * Rows written before their record is held. A large object's chunk, a
//!   batch of rows inserted together and the records of rows given by
//!   column are admitted for their bytes before they go to the table
//!   (`State::admit_written`), and a chunk's object header is within a
//!   page.
//! * The pages written back. Each goes to a side file, which holds a page
//!   once however often it is written (`disk/shadow.rs`). Those written
//!   back between two admissions were dirty in the pool at the first,
//!   at most STORAGE.POOL_BYTES, or made dirty by the one change between
//!   beyond the bytes admitted for it, the space its rows' pages leave free
//!   and of each index the pages its entries and a split write, W.
//!
//! So the bytes counted pass what the first admission saw by at most
//! STORAGE.POOL_BYTES, W and a page beside a segment. The admission left
//! the reserve, twice the side files and the pool, and the catalog and a
//! segment, below the limit. That covers the pool and the segment once,
//! and leaves the pool once more for W and the page. A change whose row's
//! pages fit in the pool, as a pool of any useful size holds them, so
//! never takes the files past the limit, and another past it by no more
//! than what those pages pass the pool by. Each statement running at once
//! may write its own such bytes, as each is admitted alone.
//!
//! \[DESIGN\] A database that is a member of a group is also bounded by
//! the room the others report (RULES.md D1483, `Space`). Its driver
//! gives it the least, which a change must fit as it fits its own.
//!
//! \[DESIGN\] What a node grows on its own, apart from any change, is
//! bounded too (RULES.md D3420 to D3424). A checkpoint comes due once what
//! it gives back takes a share of the limit (`Registry::checkpoint_owed`),
//! retention keeps no more than a share of it before the checkpoint
//! (`Space::retained`), and the spill files and a state transfer's staged
//! files grow only as the room admits them (`room/scratch.rs`,
//! `room/staged.rs`).

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use super::Registry;
use super::meter::Part;

mod scratch;
mod staged;

use crate::disk::buffer::{BufferPool, FileId};
use crate::error::{Code, Result, SqlError, SqlState};
pub use staged::Staging;

/// How many times a checkpoint may hold the staged pages, the side files'
/// and the pool's, once in the sealed side file and once more as its
/// commit copies them into the data file before the side file goes.
const STAGED_COPIES: u64 = 2;

/// \[DESIGN\] What `Space::allows` gives of a database whose files have
/// no limit, a change of any size admitted (RULES.md D1483).
pub const UNBOUNDED: u64 = u64::MAX;

// The shares of STORAGE.MAX_BYTES that what checkpoints let grow may take,
// as divisors (RULES.md D3420, D3421).

/// \[DESIGN\] The share of the limit, as its divisor, past which what a
/// checkpoint gives back makes one due (RULES.md D3420). That is the log
/// since the last and the side files, counted as the limit counts them,
/// once and thrice. A quarter, with retention's eighth, leaves the log and
/// the side files with their reserve under three eighths of the limit, and
/// the rest to the data file, the catalog, the pool's part of the reserve
/// and the spill files.
pub const CHECKPOINT_SHARE: u64 = 4;

/// \[DESIGN\] The share of the limit, as its divisor, that retention may
/// keep of the log before the last checkpoint, whatever
/// REPLICATION.RETAIN_BYTES asks (RULES.md D3421). It is half the share
/// that makes a checkpoint due, so the log a member keeps, retained and
/// since the checkpoint, stands within three eighths of the limit.
pub const RETAINED_SHARE: u64 = 8;

/// \[DESIGN\] The room a database's files leave under STORAGE.MAX_BYTES,
/// as a member of a group reports it to the others (RULES.md D1483).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Space {
    /// The bytes its files hold, less the free pages of its data file.
    pub used: u64,
    /// The reserve its checkpoints keep (RULES.md D1482).
    pub reserve: u64,
    /// STORAGE.MAX_BYTES; 0 for none.
    pub max: u64,
}

impl Space {
    /// One more than the bytes a change may still write, so 0 once the
    /// files with the reserve are past the limit, and `UNBOUNDED` with no
    /// limit. A change of `extra` bytes fits while `extra` is less.
    pub fn allows(&self) -> u64 {
        if self.max == 0 {
            return UNBOUNDED;
        }
        self.max.checked_sub(self.used.saturating_add(self.reserve)).map_or(0, |left| left.saturating_add(1))
    }

    /// \[DESIGN\] The bytes of the log before the last checkpoint that
    /// retention keeps of the `asked` REPLICATION.RETAIN_BYTES, held to
    /// `RETAINED_SHARE` of the limit (RULES.md D3421). With no limit, all
    /// asked.
    pub fn retained(&self, asked: u64) -> u64 {
        if self.max == 0 {
            return asked;
        }
        asked.min(self.max.checked_div(RETAINED_SHARE).unwrap_or(0))
    }
}

/// The least room the other members of the group leave, as
/// `Space::allows` gives it, `UNBOUNDED` until a driver tells one.
struct Group(AtomicU64);

impl Default for Group {
    fn default() -> Group {
        Group(AtomicU64::new(UNBOUNDED))
    }
}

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
    /// The room the group's other members leave (RULES.md D1483).
    group: Group,
    /// Whether its file system keeps a cache, as a store's does, that
    /// STORAGE.CACHE_BYTES sizes (RULES.md D2521).
    cached: AtomicBool,
    /// The STORAGE.CACHE_BYTES last applied to it, 0 before the first.
    cache_bytes: AtomicUsize,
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

    /// Takes whether its file system keeps a cache STORAGE.CACHE_BYTES
    /// sizes, as a store's does, and `bytes`, the value applied to it
    /// (RULES.md D2521).
    pub(crate) fn hold_cache(&self, cached: bool, bytes: usize) {
        self.room.cached.store(cached, Ordering::Release);
        self.room.cache_bytes.store(bytes, Ordering::Release);
    }

    /// The STORAGE.CACHE_BYTES last applied to its file system, 0 before
    /// the first, whose opener made its cache.
    pub(crate) fn cache_bytes(&self) -> usize {
        self.room.cache_bytes.load(Ordering::Acquire)
    }

    /// Whether its file system keeps such a cache, as last told.
    pub(crate) fn caches(&self) -> bool {
        self.room.cached.load(Ordering::Acquire)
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
        let allows = self.room.group.0.load(Ordering::Acquire);
        if allows != UNBOUNDED && extra >= allows {
            return Err(group_full());
        }
        if self.fits_own(extra) { Ok(()) } else { Err(full()) }
    }

    /// Whether `extra` bytes more fit its own limit with the reserve, the
    /// data file's free pages taken off only once the bytes alone would
    /// not (RULES.md D1482). Anything fits no limit, or a database opened
    /// from no directory.
    fn fits_own(&self, extra: u64) -> bool {
        let max = self.room.max.load(Ordering::Acquire);
        if max == 0 || !self.meter.rooted() {
            return true;
        }
        let (used, reserve) = (self.meter.total().saturating_add(extra), self.reserve());
        used.saturating_add(reserve) <= max || used.saturating_sub(self.room.free_bytes()).saturating_add(reserve) <= max
    }

    /// \[DESIGN\] The room its files leave, which a member reports to its
    /// group (RULES.md D1483). None of a database opened from no directory.
    pub(crate) fn space(&self) -> Option<Space> {
        if !self.meter.rooted() {
            return None;
        }
        let used = self.meter.total().saturating_sub(self.room.free_bytes());
        Some(Space { used, reserve: self.reserve(), max: self.room.max.load(Ordering::Acquire) })
    }

    /// \[DESIGN\] Takes `allows`, of `Space::allows`, as the least room the
    /// group's other members leave, which its changes must fit too
    /// (RULES.md D1483).
    pub(crate) fn hold_group(&self, allows: u64) {
        self.room.group.0.store(allows, Ordering::Release);
    }
}

/// \[DESIGN\] The refusal of a change past STORAGE.MAX_BYTES. Class 53 begins
/// with a digit the standard leaves to the implementation [ISO/IEC
/// 9075-2:2023 §24.1, IC018], and 53100 is its subclass of a full disk.
fn full() -> SqlError {
    let why = "the change would leave the database's files past STORAGE.MAX_BYTES, with the room its checkpoints keep";
    SqlError::new(Code::Resources, format!("[DESIGN] RULES.md D1482: {why}")).with_state(SqlState::DISK_FULL)
}

/// \[DESIGN\] The refusal of a change another member of the group has no
/// room for, of the same condition as `full` (RULES.md D1483).
fn group_full() -> SqlError {
    let why = "the change would leave the files of a member of the group past its STORAGE.MAX_BYTES, with the room its checkpoints keep";
    SqlError::new(Code::Resources, format!("[DESIGN] RULES.md D1483: {why}")).with_state(SqlState::DISK_FULL)
}

// Unit tests of the free pages taken off and the room of a group
// (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
