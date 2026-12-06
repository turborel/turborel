//! \[EXTENSION\] What a database counts of its work, as a server's
//! INFORMATION_SCHEMA.SERVER shows it (RULES.md D1487). Each count is kept
//! where its work is, so none takes a lock or a shared cache line as the
//! work goes on, and the sum is made as it is read.
//!
//! * Of its sessions, the rows read and written and when the last call
//!   ended. Each session keeps its own block (`txn/stop/activity/counts.rs`).
//!   A session lists it here as its first statement runs, and the sum
//!   reads every one listed. A session's block, once no session holds it,
//!   is folded into the counts of sessions ended as the list is next read
//!   or added to, as the statements' tallies are (`system/statements.rs`).
//! * Of its data file, the buffer pool's hits and misses and the pages read
//!   and written, from the pool's and the pager's own counts.
//! * Of its log, the bytes appended since it was set. They are told by the
//!   log's positions (`Log::bytes_between`, RULES.md D1231), from where they
//!   were last read to the log's end, and added up as they are read. So a
//!   log that numbers its records, as a replica's does, loses no more than
//!   the bytes of records it let go between two reads.
//! * Of its archive, the bytes not yet archived (`backup/archive.rs`).
//! * Of its store, if it is kept on one, the cache's bytes, hits and misses
//!   and the calls made of the store (`disk/store/counts.rs`, RULES.md
//!   D3542), and whether it still holds its claim (RULES.md D3541).
//! * Of its column store's conditions' cache, the frozen groups its scans
//!   found in it and those they did not, and the bytes it holds
//!   (`columns/conditions.rs`, RULES.md D3859).
//!
//! Every count but the log's and the archive's begins at 0 as the database
//! is made, and counts on as it is opened again in place, as its counts of
//! transactions ended do (`ended.rs`). When they began is kept with what
//! ran (`system::Ran`, RULES.md D2550), and goes on as they do.

use std::sync::{Arc, Mutex};

use super::Database;
use super::handles::WeakDatabase;
use crate::disk::store::StoreCounts;
use crate::log::{Log, Lsn};
use crate::sync::lock_builtin;
use crate::txn::{Counted, SessionCounts};

/// The counts of sessions: each one's listed, and the sum of those ended.
#[derive(Default)]
pub(in crate::db) struct Counts {
    live: Mutex<Vec<Arc<SessionCounts>>>,
    ended: Mutex<Counted>,
    /// Where the log's bytes were last read to, and those read so far.
    log: Mutex<(Option<Lsn>, u64)>,
}

impl Counts {
    /// Lists `counts`, a session's, to be summed with the others.
    pub(in crate::db) fn list(&self, counts: &Arc<SessionCounts>) {
        let mut live = lock_builtin(&self.live);
        self.retire(&mut live);
        live.push(Arc::clone(counts));
    }

    /// Folds the counts of sessions ended, held by `live` alone, into those
    /// of sessions ended.
    fn retire(&self, live: &mut Vec<Arc<SessionCounts>>) {
        let mut ended = lock_builtin(&self.ended);
        live.retain(|c| {
            let gone = Arc::strong_count(c) == 1;
            if gone {
                *ended = ended.plus(c.now());
            }
            !gone
        });
    }

    /// The sum of every session's counts, ended or not.
    fn sessions(&self) -> Counted {
        let mut live = lock_builtin(&self.live);
        self.retire(&mut live);
        let ended = *lock_builtin(&self.ended);
        live.iter().fold(ended, |sum, c| sum.plus(c.now()))
    }

    /// The bytes `log` appended since it was set, those since the last read
    /// added now. A log not yet counted from is counted from its end. The
    /// log is asked with no lock held (RULES.md R-ERR-4). Of two reads at
    /// once, the bytes are added by the first to come back, and the other
    /// leaves the rest to the next read.
    fn log_bytes(&self, log: &dyn Log) -> u64 {
        let from = lock_builtin(&self.log).0;
        let end = log.end();
        let more = from.map_or(0, |from| log.bytes_between(from, end));
        let mut seen = lock_builtin(&self.log);
        if seen.0 == from {
            seen.1 = seen.1.saturating_add(more);
            seen.0 = Some(end);
        }
        seen.1
    }

    /// `log` is set in place of `before`, whose bytes are counted first.
    /// Its own are counted from its end.
    pub(in crate::db) fn log_set(&self, before: Option<&dyn Log>, log: &dyn Log) {
        if let Some(before) = before {
            self.log_bytes(before);
        }
        let end = log.end();
        lock_builtin(&self.log).0 = Some(end);
    }
}

/// \[EXTENSION\] What a database counted of its work, read at one moment
/// (RULES.md D1487).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DatabaseCounts {
    /// Of every session, the rows its scans read, the rows its data
    /// changes wrote as each one's ROW_COUNT says, and when its last call
    /// ended.
    pub sessions: Counted,
    /// The pages the data file's buffer pool found held.
    pub pool_hits: u64,
    /// The pages it read in, not finding them held.
    pub pool_misses: u64,
    /// The pages of the data file read from disk, those never written
    /// left out.
    pub pages_read: u64,
    /// The pages of the data file written to disk.
    pub pages_written: u64,
    /// The bytes the log appended since it was set.
    pub log_bytes: u64,
    /// The bytes of the log's records not yet archived, none while
    /// archiving is off.
    pub archive_pending_bytes: Option<u64>,
    /// The bytes the database holds on disk, if known.
    pub bytes_on_disk: Option<u64>,
    /// \[EXTENSION\] When these counts began, in microseconds from 1970,
    /// none of a database closed (RULES.md D2550).
    pub since: Option<i64>,
    /// \[EXTENSION\] What its store counted, none off a store (RULES.md
    /// D3542).
    pub store: Option<StoreCounts>,
    /// \[EXTENSION\] Whether it holds its store's claim, none off a store
    /// (RULES.md D3541).
    pub store_state: Option<StoreState>,
    /// \[EXTENSION\] The frozen groups its scans found in the conditions'
    /// cache, those they asked it for and did not find, and the bytes it
    /// holds (RULES.md D3859).
    pub condition_hits: u64,
    /// See `condition_hits`.
    pub condition_misses: u64,
    /// See `condition_hits`.
    pub condition_bytes: u64,
}

/// \[EXTENSION\] Whether a database kept on a store still holds the claim
/// of its space, as SERVER's STORE_STATE shows it (RULES.md D3541).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreState {
    /// It holds the claim, and serves.
    Holding,
    /// Another opener claimed the space since, so it serves nothing.
    Fenced,
}

impl StoreState {
    /// The word SERVER shows it by.
    pub fn word(self) -> &'static str {
        match self {
            StoreState::Holding => "HOLDING",
            StoreState::Fenced => "FENCED",
        }
    }
}

impl Database {
    /// \[EXTENSION\] Lists `counts`, a session's, with the database's, the
    /// first time it is asked to.
    pub(in crate::db) fn list_counts(&self, counts: (&Arc<SessionCounts>, bool)) {
        if counts.1 {
            self.0.counts.list(counts.0);
        }
    }

    /// \[EXTENSION\] What it counted of its work, as SERVER shows it
    /// (RULES.md D1487). A count it cannot read now, as of a database closed,
    /// is 0.
    pub fn counted(&self) -> DatabaseCounts {
        let st = self.snapshot().ok();
        let data = st.as_ref().and_then(|st| st.rekey.data());
        let held = data.as_ref().map(|(pool, _)| pool.counts()).unwrap_or_default();
        let pager = data.and_then(|(pool, file)| pool.pager_counts(file).ok()).unwrap_or_default();
        let log = st.as_ref().and_then(|st| st.log.clone());
        let conditions = st.as_ref().map(|st| st.ran.conditions.counts()).unwrap_or_default();
        DatabaseCounts {
            sessions: self.0.counts.sessions(),
            pool_hits: held.hits,
            pool_misses: held.misses,
            pages_read: pager.reads.saturating_sub(pager.new_reads),
            pages_written: pager.writes,
            log_bytes: log.as_deref().map_or(0, |log| self.0.counts.log_bytes(log)),
            archive_pending_bytes: log.as_deref().and_then(|log| self.archive_pending(log)),
            bytes_on_disk: st.as_ref().and_then(|st| st.files.counted_on_disk()),
            since: st.as_ref().map(|st| st.ran.counts_since.get()),
            store: self.background().backups.store_counts(),
            store_state: st.as_deref().and_then(store_state_of),
            condition_hits: conditions.hits,
            condition_misses: conditions.misses,
            condition_bytes: conditions.bytes,
        }
    }

    /// \[EXTENSION\] Whether it holds its claim of its store's space, none
    /// off a store or once closed, as SERVER and the default's DATABASES
    /// show it (RULES.md D3541).
    pub fn store_state(&self) -> Option<StoreState> {
        self.snapshot().ok().as_deref().and_then(store_state_of)
    }

    /// \[DESIGN\] Its sessions read the CPU clock once in each `every`, on
    /// average, in place of `txn::CPU_EVERY`, so a test of the estimate it
    /// gives takes many reads in a short run (RULES.md D2547).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned.
    #[cfg(feature = "test-hooks")]
    pub fn set_cpu_every(&self, every: std::time::Duration) -> crate::error::Result<()> {
        self.snapshot()?.ran.statements.set_cpu_every(every);
        Ok(())
    }

    /// \[EXTENSION\] A handle that reads its counts, as SERVER does, and
    /// keeps no more of it alive.
    pub fn counting(&self) -> Counting {
        Counting(self.downgrade())
    }
}

/// \[EXTENSION\] A handle to a database's counts that keeps it from
/// going no longer than a read.
pub struct Counting(WeakDatabase);

impl Counting {
    /// What its database counted now, none once it is gone.
    pub fn now(&self) -> Option<DatabaseCounts> {
        self.0.upgrade().map(|db| db.counted())
    }

    /// \[EXTENSION\] The microseconds of CPU its database's own threads
    /// spent, none once it is gone or where it is not known (RULES.md D3570).
    pub fn cpu_micros(&self) -> Option<u64> {
        self.0.upgrade().and_then(|db| db.cpu_micros())
    }
}

/// Whether `st` holds its claim of its store's space, none off a store.
fn store_state_of(st: &super::State) -> Option<StoreState> {
    st.files.holds_claim().then(|| if st.files.confirm_held() { StoreState::Holding } else { StoreState::Fenced })
}
