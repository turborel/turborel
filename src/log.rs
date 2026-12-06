//! \[DESIGN\] The log (RULES.md D25). It is an ordered, durable record of
//! what the database changed, and the one commit point of every
//! transaction. The database owns the protocol and the records' format.
//! Where the records go is an extension point, `Log`.
//!
//! Two logs are built in. `MemoryLog` keeps records in memory and is not
//! durable, as suits a database whose engines keep no data between runs.
//! `FileLog` (`log/file.rs`) keeps segments of block files in a directory.
//!
//! To a `Log`, a record is bytes. What the database writes in them is
//! `record`. That covers row changes, schema changes, settings, users,
//! checkpoints and the ends of transactions. A record of a table with
//! encodings is sealed through them (`sealed`).

mod file;
pub mod marks;
pub mod record;
pub mod sealed;
mod streams;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

pub use file::{
    DEFAULT_DURABILITY, DEFAULT_FILL_AHEAD, DEFAULT_SEGMENT_SIZE, FileLog, FileLogOptions, LAST_SEGMENT, LOG_BUFFER, LogCounts,
    LogRecovery, MAX_SEGMENT_SIZE, MIN_SEGMENT_SIZE, OFFSET_BITS,
};
pub use streams::{StreamPositions, get_streams, put_streams};

use crate::disk::encoding::Pipeline;
use crate::disk::io::Durability;
use crate::error::{Code, Result, SqlError};
use crate::hash::HashFunction;
use crate::sync::lock_builtin;

/// \[DESIGN\] The name of a log that gives none of its own (`Log::name`).
/// No built-in setting is in its group, so what it declares is never taken
/// for the database's own (RULES.md D36).
pub const LOG_PLUGIN: &str = "log_plugin";

/// \[DESIGN\] The share of the memory budget, as its divisor, that the
/// records of a log held in memory may take since the last checkpoint, and
/// that its retention may keep before it (RULES.md D3306). Such a log, a
/// group's, holds its window once (D3301), and a view change or a catch-up
/// holds at most three more of its size at once, the frame sent, a frame
/// taken from another member and that member's log decoded (D3302). So a
/// window of an eighth of the budget, halved between the two, peaks at half
/// the budget, and leaves the other half to the pools and work areas, as
/// standing reservations leave half of the rest to work grants (D683).
pub const HELD_LOG_SHARE: usize = 16;

/// \[DESIGN\] A log position, which is where a record is. Positions only
/// increase in the order records are appended. The database orders commits
/// by them, and engines their row versions (RULES.md D25, D29).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Lsn(pub u64);

/// What a log can promise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogCapabilities {
    /// Whether what `sync` returns for survives a crash.
    pub durable: bool,
}

/// The records of a log from a position, in order, each with its position.
pub type Records<'a> = Box<dyn Iterator<Item = Result<(Lsn, Vec<u8>)>> + 'a>;

/// \[DESIGN\] A log, an extension point (RULES.md D25, R-SAFE-3).
///
/// The contract follows. `test/integration/log.rs` checks it for the
/// built-in logs, the same tests for each.
/// * `append` returns a position higher than that of every record whose
///   append returned before it began. Records whose appends overlap in time
///   may take their positions in either order.
/// * After `sync(p)` returns, the record at `p`, and every record whose
///   append returned before `sync` began, survive a crash, if the log is
///   durable.
/// * `read_from(p)` yields every record at or after `p`, each with the
///   position `append` returned and the bytes appended, in position order.
///   `p` is 0, a position `append` returned, or `end`.
/// * `read_at(p)` returns the record `append` returned `p` for, while
///   the log holds it, and none for a position it never gave.
/// * `truncate_before(p)` may remove records before `p`, never one at or
///   after it. A position it removed is synced as one durable, as a
///   writer that appended before the truncation may sync it after.
/// * Methods may be called from several threads at once (`Send + Sync`), and
///   never call back into the database (RULES.md R-ERR-4).
pub trait Log: Send + Sync {
    /// Its name, for its settings. The default is `LOG_PLUGIN`, which no
    /// built-in setting is under (RULES.md D36).
    fn name(&self) -> &'static str {
        LOG_PLUGIN
    }
    /// \[DESIGN\] Itself as it declares settings and is told them
    /// (`Configurable`, RULES.md D36), if it has any. They are declared as
    /// the database is given it (`Database::set_log`). The default is none.
    fn configurable(&self) -> Option<&dyn crate::settings::Configurable> {
        None
    }
    /// What the log promises now. A log whose durability changes while it
    /// is open (`set_durability`) tells the one it keeps now. The Strict
    /// policy reads it at each write (RULES.md D25).
    fn capabilities(&self) -> LogCapabilities;
    /// Makes its syncs from now on as durable as `durability` says, as far
    /// as it can. `durability` is the database's LOG.DURABILITY, told as the
    /// database is given the log and after each change of it (RULES.md D25,
    /// D36). `capabilities` then tells what it promises. The default changes
    /// nothing, for a log that keeps one durability.
    fn set_durability(&self, _durability: Durability) {}
    /// \[DESIGN\] Writes what it keeps in files from now on checksummed with
    /// `hash` and encoded through `pipeline`, as STORAGE.CHECKSUM_KEY and
    /// STORAGE.ENCODINGS say. It is told as the database is given the log
    /// and after each change (RULES.md D48). A file log begins a segment so
    /// at its next append. What it wrote before is read as it was. The
    /// default changes nothing, for a log that keeps no files.
    fn set_formats(&self, _hash: Arc<dyn HashFunction>, _pipeline: Pipeline) {}
    /// \[DESIGN\] How many of the files it keeps are in other formats
    /// than `set_formats` last gave (RULES.md D48). For a file log these are
    /// segments, which go as checkpoints truncate them. The default is none,
    /// for a log that keeps no files.
    fn formats_behind(&self) -> u64 {
        0
    }
    /// Appends `record`, and returns its position.
    ///
    /// # Errors
    ///
    /// The log did not store it (SQLCODE -915 for an I/O error). Or, as
    /// SQLCODE -922 (SQLSTATE 08007), the append failed though the record
    /// may stand, as a replica's log answers a journal write that failed
    /// after it may have queued the record's bytes. The log then takes no
    /// record until the database is opened again from what it holds. A
    /// database told so of a transaction's record or a definition takes no
    /// change meanwhile, as after a failed sync, and answers the commit in
    /// doubt (RULES.md D3401, D25). Any other answer means the record was
    /// not written.
    fn append(&self, record: &[u8]) -> Result<Lsn>;
    /// \[DESIGN\] Appends each of `records`, in order, as `append` does
    /// one. It returns their positions, in the same order, each higher than
    /// the one before. A record whose append begins meanwhile may take a
    /// position among them. A transaction's records go so at its commit
    /// (RULES.md D25). The default is `append` of each.
    ///
    /// # Errors
    ///
    /// As `append`. The records before the one refused may be appended.
    fn append_all(&self, records: &[Vec<u8>]) -> Result<Vec<Lsn>> {
        records.iter().map(|record| self.append(record)).collect()
    }
    /// \[DESIGN\] (RULES.md D882) Appends the records laid end to end
    /// in `bytes`, each ending at its place in `ends`, in order, as
    /// `append_all` appends them. A transaction's go so at its commit, from
    /// the one buffer it holds them in. The default is `append_all` of a
    /// copy of each.
    ///
    /// # Errors
    ///
    /// As `append_all`.
    fn append_run(&self, bytes: &[u8], ends: &[usize]) -> Result<Vec<Lsn>> {
        self.append_all(&run_records(bytes, ends).map(<[u8]>::to_vec).collect::<Vec<_>>())
    }
    /// \[DESIGN\] (RULES.md D1146) Appends one record whose bytes are
    /// `parts` end to end, as `append` appends one. A load's group goes so,
    /// as its head and its extent, which a log on disk writes with no copy
    /// made. The default is `append` of them joined.
    ///
    /// # Errors
    ///
    /// As `append`.
    fn append_parts(&self, parts: &[&[u8]]) -> Result<Lsn> {
        self.append(&parts.concat())
    }
    /// Makes the record at `through`, and every earlier one, durable.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `through` is not a position of this log. SQLCODE -915
    /// if the sync fails, when nothing more is promised. The database then
    /// takes no change until it is opened again (RULES.md D25). A sync
    /// tried again after one failed may succeed without what the failed
    /// one lost, so the file log fails every later sync too.
    fn sync(&self, through: Lsn) -> Result<()>;
    /// \[DESIGN\] As `sync`, returning the position before which every
    /// record is now durable, past `through`. A group commit's sync may make
    /// records appended after `through` durable too. Those waiting on them
    /// can then count them as such without a sync of their own. The default
    /// is just past `through`.
    ///
    /// # Errors
    ///
    /// As `sync`.
    fn sync_reached(&self, through: Lsn) -> Result<Lsn> {
        self.sync(through)?;
        Ok(Lsn(through.0.saturating_add(1)))
    }
    /// \[DESIGN\] Whether it holds records in memory before it writes
    /// them (`write_buffered`, RULES.md D921). The default is false.
    fn buffers(&self) -> bool {
        false
    }
    /// \[DESIGN\] Writes the records it holds in memory, if it holds any
    /// before it writes them, as the file log holds a segment's (RULES.md
    /// D921). They are then where a failure of the process leaves them,
    /// though durable only once synced. The default does nothing, for a log
    /// that holds none.
    ///
    /// # Errors
    ///
    /// As `append`.
    fn write_buffered(&self) -> Result<()> {
        Ok(())
    }
    /// The records at or after `from`, in order.
    fn read_from(&self, from: Lsn) -> Records<'_>;
    /// The record at `at`, if the log holds one there. The default is the
    /// first record `read_from(at)` yields, if it is at `at`.
    ///
    /// # Errors
    ///
    /// As `read_from`'s records.
    fn read_at(&self, at: Lsn) -> Result<Option<Vec<u8>>> {
        let first = self.read_from(at).next().transpose()?;
        Ok(first.filter(|(lsn, _)| *lsn == at).map(|(_, record)| record))
    }
    /// Removes records before `before`, as far as the log stores them in
    /// pieces it can remove whole.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if what is to be removed cannot be.
    fn truncate_before(&self, before: Lsn) -> Result<()>;
    /// \[EXTENSION\] Appends `record`, the database's record of the group
    /// of replicas keeping it reconfigured to `members`, each its number
    /// and `host:port`, as the last record of the group's epoch (RULES.md
    /// D57). It returns the position it has, synced like any. The default
    /// refuses, for a database kept by no group.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the log is no group's, or the group's replica serves
    /// as no primary. As `append`.
    fn reconfigure(&self, _record: &[u8], _members: &[(u32, String)]) -> Result<Lsn> {
        Err(SqlError::new(
            Code::Api,
            "[EXTENSION] RULES.md D57: the database is kept by no group of replicas, so it has no members to reconfigure",
        ))
    }
    /// \[EXTENSION\] The members of the epoch of the group of replicas
    /// keeping it, by number with their addresses, once its replica knows
    /// them, so a change naming them is known done (RULES.md D2939). The
    /// default is none, for a database kept by no group.
    fn members(&self) -> Option<Vec<(u32, String)>> {
        None
    }
    /// \[EXTENSION\] Asks the group of replicas keeping it to hand primacy
    /// to `member` by one view change (RULES.md D1490), and returns once
    /// this replica, its primary, has given its view up for the member's.
    /// The default refuses, for a database kept by no group.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the log is no group's, or its replica serves as no
    /// primary. SQLCODE -910 (SQLSTATE TBR03) if `member` is no member, is
    /// the primary, or is not caught up. SQLCODE -919 (SQLSTATE 08006) if
    /// the replica stopped serving first.
    fn hand_over(&self, _member: u32) -> Result<()> {
        Err(SqlError::new(
            Code::Api,
            "[EXTENSION] RULES.md D1490: the database is kept by no group of replicas, so it has no primacy to hand over",
        ))
    }
    /// The position after the last record appended.
    fn end(&self) -> Lsn;
    /// \[EXTENSION\] Through where the group of replicas keeping it knows
    /// its records committed, all of them held (RULES.md D57, D1413). A
    /// database following the log, opened from its files, recovers through
    /// it, not from its last checkpoint alone. The default is none known,
    /// for a log that no group keeps.
    fn committed(&self) -> Lsn {
        Lsn(0)
    }
    /// \[DESIGN\] The bytes of the records appended from position `from` to
    /// position `to`, as the log's own layout tells them (RULES.md D1231).
    /// None if `to` comes first. A log whose positions are its bytes answers
    /// from the positions alone. One whose positions number its records
    /// answers from the marks it keeps as it appends (`marks.rs`). The
    /// checkpoint's count of the log's bytes asks it at each commit that
    /// wrote (CHECKPOINT.AFTER_BYTES, RULES.md D1137). So it takes no lock
    /// the appends contend for where the layout spares it.
    fn bytes_between(&self, from: Lsn, to: Lsn) -> u64;
    /// \[DESIGN\] Whether the database writing to it may serve a
    /// statement's reads now, asked as each statement begins. A log a group
    /// of replicas keeps refuses them on a primary that has not lately
    /// confirmed a quorum follows its view (RULES.md D1417). It is asked of
    /// every statement, so it takes no lock. The default serves every read.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 (SQLSTATE 08006) if the reads are not confirmed.
    fn confirm_reads(&self) -> Result<()> {
        Ok(())
    }
    /// \[DESIGN\] Whether the database writing to it may take a login now.
    /// A log a group of replicas keeps refuses one while its replica, made
    /// again after a crash, has yet to rejoin its group, as its database
    /// may hold less than it served (RULES.md D4144). It takes no lock. The
    /// default takes every login.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 (SQLSTATE 08T02) while the replica rejoins.
    fn refuse_logins(&self) -> Result<()> {
        Ok(())
    }
    /// \[DESIGN\] Whether it holds its records in memory, as a group's log
    /// does (RULES.md D3306). A checkpoint of a database writing to such a
    /// log then comes due once the records since the last take a share of
    /// its memory budget (`HELD_LOG_SHARE`), so the log can let them go. By
    /// default a log keeps its records in files.
    fn holds_records(&self) -> bool {
        false
    }
}

/// \[DESIGN\] (RULES.md D882) The records of a run laid end to end in
/// `bytes`, each ending at its place in `ends`, in order
/// (`Log::append_run`). An end past `bytes`, or before the one before it,
/// gives an empty record.
pub fn run_records<'r>(bytes: &'r [u8], ends: &'r [usize]) -> impl ExactSizeIterator<Item = &'r [u8]> + Clone {
    (0..ends.len()).map(move |at| {
        let start = at.checked_sub(1).and_then(|before| ends.get(before)).copied().unwrap_or(0);
        ends.get(at).and_then(|&end| bytes.get(start..end)).unwrap_or_default()
    })
}

/// \[DESIGN\] A log in memory. Records survive only as long as the process,
/// whatever LOG.DURABILITY says (`Log::set_durability`, not overridden).
/// Positions are 1, 2, 3, and so on. Appends take turns under one short lock.
#[derive(Debug, Default)]
pub struct MemoryLog {
    state: Mutex<MemoryState>,
}

/// What a `MemoryLog` holds under its lock.
#[derive(Debug, Default)]
struct MemoryState {
    /// The records kept, oldest first.
    records: VecDeque<(Lsn, Vec<u8>)>,
    /// Their bytes (RULES.md D1231).
    marks: marks::ByteMarks,
    /// The last position given.
    last: u64,
    /// Whether it keeps every record, letting none go.
    whole: bool,
}

impl MemoryLog {
    /// An empty log.
    pub fn new() -> MemoryLog {
        MemoryLog::default()
    }

    /// \[EXTENSION\] An empty log whose first record takes the position
    /// after `last`, as a restore's own records follow its seed's (RULES.md
    /// D3600).
    pub fn after(last: Lsn) -> MemoryLog {
        MemoryLog { state: Mutex::new(MemoryState { last: last.0, ..MemoryState::default() }) }
    }

    /// \[EXTENSION\] `after`, keeping every record it takes, so a checkpoint
    /// lets none go. A range restored in place appends them all to its
    /// group's log at their own positions, so the log reaches the
    /// position its new checkpoint holds every record before (RULES.md
    /// D3752).
    pub fn whole_after(last: Lsn) -> MemoryLog {
        MemoryLog { state: Mutex::new(MemoryState { last: last.0, whole: true, ..MemoryState::default() }) }
    }
}

impl Log for MemoryLog {
    fn capabilities(&self) -> LogCapabilities {
        LogCapabilities { durable: false }
    }
    fn append(&self, record: &[u8]) -> Result<Lsn> {
        let mut state = lock_builtin(&self.state);
        state.last = state.last.checked_add(1).ok_or_else(|| SqlError::new(Code::Api, "[DESIGN] the log has no position left"))?;
        let lsn = Lsn(state.last);
        state.records.push_back((lsn, record.to_vec()));
        state.marks.push(record.len());
        Ok(lsn)
    }
    fn sync(&self, through: Lsn) -> Result<()> {
        if through.0 > lock_builtin(&self.state).last {
            return Err(SqlError::new(Code::Api, format!("[DESIGN] the log has no position {} yet", through.0)));
        }
        Ok(())
    }
    fn read_from(&self, from: Lsn) -> Records<'_> {
        let state = lock_builtin(&self.state);
        let records: Vec<(Lsn, Vec<u8>)> = state.records.iter().filter(|(lsn, _)| *lsn >= from).cloned().collect();
        Box::new(records.into_iter().map(Ok))
    }
    /// Positions are consecutive, so a record is found by its distance from
    /// the first kept.
    fn read_at(&self, at: Lsn) -> Result<Option<Vec<u8>>> {
        let state = lock_builtin(&self.state);
        let first = state.records.front().map_or(0, |(lsn, _)| lsn.0);
        let found = at.0.checked_sub(first).and_then(|i| usize::try_from(i).ok()).and_then(|i| state.records.get(i));
        Ok(found.filter(|(lsn, _)| *lsn == at).map(|(_, record)| record.clone()))
    }
    fn truncate_before(&self, before: Lsn) -> Result<()> {
        let mut state = lock_builtin(&self.state);
        while !state.whole && state.records.front().is_some_and(|(lsn, _)| *lsn < before) {
            state.records.pop_front();
            state.marks.drain_front(1);
        }
        Ok(())
    }
    fn end(&self) -> Lsn {
        Lsn(lock_builtin(&self.state).last.saturating_add(1))
    }
    /// Positions are consecutive, so a position's place is its distance from
    /// the first kept.
    fn bytes_between(&self, from: Lsn, to: Lsn) -> u64 {
        let state = lock_builtin(&self.state);
        let first = state.records.front().map_or(state.last.saturating_add(1), |(lsn, _)| lsn.0);
        state.marks.between(marks::place(first, from.0), marks::place(first, to.0))
    }
}
