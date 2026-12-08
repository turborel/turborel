//! \[DESIGN\] A transaction's log records held until it commits (RULES.md
//! D25, D470). Each row change is encoded as it is made and kept in the
//! transaction's own buffer, with no lock another session takes and no
//! write. At its commit the records and the commit record go to the log
//! together in one write (`Log::append_run`). So a transaction writes the
//! log once.
//!
//! The records are held end to end in one buffer, each encoded where it is
//! kept, with where each ends beside them (RULES.md D882). The log frames
//! them from there. A transaction's buffers go to its thread as it ends,
//! for the next one begun there. So holding a record allocates nothing
//! once a thread has run a transaction of its size.
//!
//! The data file moves only at a checkpoint, so no page holding a change is
//! durable before a checkpoint is. A checkpoint, while its gate is shut,
//! first writes every open transaction's held records
//! (`Transactions::write_held`). So the image never holds a change whose
//! record comes after it in the log. Conflicting changes are ordered by
//! their commits (RULES.md D29), which order their records too. A later
//! writer's records are written after the commit that let it write.
//!
//! A transaction holding more than `HELD_BYTES` writes them as a run of its
//! own, under the gate, and holds on from there. A record's place in the
//! log is known only once it is written. So a place undone to is noted by
//! the record's number among the transaction's (`LogPos::Held`). Undoing
//! to a place whose records are all still held drops them, and nothing is
//! logged. Undoing to one written logs the records from it canceled
//! (`Change::StatementUndone`). For that a write notes the places of the
//! records the transaction marked (`wanted`).
//!
//! A record of a transaction reaches the log only while the transaction may
//! still commit, or with its abort record after it (RULES.md D1250). So a
//! rollback drops what it holds under the gate it undid its changes under
//! (`Txn::drop_held`). A checkpoint, which writes with the gate shut, then
//! finds none of a transaction rolled back, however long the transaction
//! is kept after. Recovery reads a record with no end after it as one of a
//! transaction a crash interrupted. It puts that transaction's rows back as
//! its records found them, over whatever was committed there since.

use std::cell::RefCell;
use std::mem;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{Transactions, TxId, TxState, Txn};
use crate::error::{Code, Result, SqlError};
use crate::hash::xxhash::Xxh3Map;
use crate::log::record::Record;
use crate::log::{Log, Lsn};
use crate::sync::{Alone, lock_builtin};

/// \[DESIGN\] The bytes of records a transaction holds before it writes
/// them as a run of their own. It is 1 MiB, so a large transaction holds
/// little, and the run is one write of a size a device takes at once.
pub(crate) const HELD_BYTES: usize = 1024 * 1024;

/// \[DESIGN\] The shards a database's map of the transactions holding
/// records is split in, by transaction id, as `txn/stop.rs` splits its own.
const HELD_SHARDS: u64 = 32;

/// The place of a record of a transaction. It is its number among the
/// transaction's records while it may still be held, or its position in
/// the log once known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LogPos {
    /// The record numbered so, from 0, in the order the transaction made
    /// them.
    Held(u64),
    /// The record at this position in the log.
    At(Lsn),
}

/// What is to be logged of the records from a place undone to.
pub(crate) enum Undone {
    /// Nothing, because they were all held and are dropped.
    Nothing,
    /// That those from this position are canceled (`Change::StatementUndone`).
    From(Lsn),
    /// The position of the first is not known, so the transaction can then
    /// only roll back.
    Unknown,
}

/// A transaction's records not yet written, and what it knows of those
/// written.
#[derive(Default)]
struct Held {
    /// The records held, oldest first, laid end to end.
    bytes: Vec<u8>,
    /// Where each ends in `bytes`.
    ends: Vec<usize>,
    /// The number of the first record held. Those before it are written.
    base: u64,
    /// The numbers of records a place undone to may name. A write notes
    /// their positions in `found`.
    wanted: Vec<u64>,
    /// The number and position of each `wanted` record written.
    found: Vec<(u64, Lsn)>,
    /// Whether a record of it may have reached the log. Its end is then
    /// logged, as an abort if it rolls back.
    reached: bool,
    /// Whether its first record written is noted as its first
    /// (`Transactions::first_logged`). That is so once a checkpoint or a run
    /// past `HELD_BYTES` wrote it before its end.
    pinned: bool,
    /// Why a write of its records failed, if one did. It can then only roll
    /// back, because what it changed is partly logged.
    lost: Option<SqlError>,
    /// Whether its transaction is over and forgotten among the database's
    /// (`Txn::forget_held`). A write of its records still in flight then
    /// notes no first record, which nothing would forget.
    over: bool,
}

impl Held {
    /// Drops the records held from the one numbered `n`, if held.
    fn truncate_from(&mut self, n: u64) {
        let keep = usize::try_from(n.saturating_sub(self.base)).unwrap_or(usize::MAX);
        if keep >= self.ends.len() {
            return;
        }
        let end = keep.checked_sub(1).and_then(|last| self.ends.get(last)).copied().unwrap_or(0);
        self.ends.truncate(keep);
        self.bytes.truncate(end);
    }

    /// How many records it holds.
    fn count(&self) -> u64 {
        u64::try_from(self.ends.len()).unwrap_or(u64::MAX)
    }
}

thread_local! {
    /// \[DESIGN\] RULES.md D882. The buffers of the last transaction that
    /// ended on this thread, empty, for the next begun here.
    static SPARE: RefCell<(Vec<u8>, Vec<usize>)> = const { RefCell::new((Vec::new(), Vec::new())) };
}

/// \[DESIGN\] A transaction's held records and the log they go to. A
/// checkpoint finds it through `Pending`.
pub(crate) struct TxLog {
    /// The log the transaction writes.
    log: Arc<dyn Log>,
    /// Its records held.
    held: Mutex<Held>,
    /// Whether a statement of it may add to what the database's files hold,
    /// so its writes to the log are admitted by STORAGE.MAX_BYTES (RULES.md
    /// D1482).
    grows: AtomicBool,
}

impl TxLog {
    /// Writes the records held, then `last`, if given, in one run of
    /// blocks. It returns `last`'s position, or the last record's, if any
    /// was written. The positions of the records wanted are noted. A first
    /// run of a transaction that goes on is noted as its first.
    ///
    /// # Errors
    ///
    /// The error of an earlier write that failed, or the log's. A failure
    /// leaves the transaction able only to roll back. One in doubt stops
    /// the database's changes (`Transactions::appended`).
    fn write(&self, shared: &Transactions, tx: TxId, last: Option<&Record>) -> Result<Option<Lsn>> {
        let ends = last.is_some();
        let (mut bytes, mut record_ends, from) = {
            let mut held = lock_builtin(&self.held);
            if let Some(lost) = &held.lost {
                return Err(lost.clone());
            }
            if held.ends.is_empty() && last.is_none() {
                return Ok(None);
            }
            let from = held.base;
            held.base = from.saturating_add(held.count());
            (mem::take(&mut held.bytes), mem::take(&mut held.ends), from)
        };
        let count = record_ends.len();
        if let Some(last) = last {
            last.encode_into(&mut bytes);
            record_ends.push(bytes.len());
        }
        // Appended with the buffer unlocked, because the log is a plug-in
        // (RULES.md R-ERR-4). Its session writes under the gate, and a
        // checkpoint with the gate shut, so the two never write it at once.
        let written = shared.appended(self.log.append_run(&bytes, &record_ends));
        let mut held = lock_builtin(&self.held);
        // Its buffers hold its next records, unless it holds some already.
        if held.ends.is_empty() {
            bytes.clear();
            record_ends.clear();
            (held.bytes, held.ends) = (bytes, record_ends);
        }
        held.reached = true;
        let lsns = written.inspect_err(|e| {
            held.lost.get_or_insert_with(|| e.clone());
        })?;
        // Most transactions mark no place, and note none.
        let noted = if held.wanted.is_empty() { 0 } else { count };
        for (n, at) in (from..).zip(lsns.iter().take(noted)) {
            if held.wanted.contains(&n) {
                held.found.push((n, *at));
            }
        }
        let first = (!ends && !held.pinned && !held.over).then(|| lsns.first().copied()).flatten();
        held.pinned |= first.is_some();
        // [DESIGN] RULES.md D1250. Noted with the buffer locked, under
        // which its transaction's end reads `pinned` and sets `over`. So
        // the end finds the first noted, and forgets it, or this write
        // finds the transaction over, and notes none.
        if let Some(first) = first {
            shared.first_logged(tx, first);
        }
        drop(held);
        shared.logged.fetch_add(u64::try_from(count).unwrap_or(u64::MAX), Ordering::Relaxed);
        Ok(lsns.last().copied())
    }
}

/// \[DESIGN\] The transactions holding records, for a checkpoint to write
/// them. They are kept in `HELD_SHARDS` shards by transaction id, each
/// alone on its cache lines. So a transaction's shard shares no line with
/// another's (RULES.md D782).
pub(crate) struct Pending {
    shards: Box<[HeldShard]>,
}

/// One shard of the transactions holding records.
type HeldShard = Alone<Mutex<Xxh3Map<TxId, Arc<TxLog>>>>;

impl Default for Pending {
    fn default() -> Self {
        Pending { shards: (0..HELD_SHARDS).map(|_| Alone::default()).collect() }
    }
}

impl Pending {
    /// The shard of `tx`, if there is one.
    fn shard(&self, tx: TxId) -> Option<&Mutex<Xxh3Map<TxId, Arc<TxLog>>>> {
        usize::try_from(tx % HELD_SHARDS).ok().and_then(|at| self.shards.get(at)).map(|shard| &shard.0)
    }
}

impl Transactions {
    /// \[DESIGN\] Writes the records every open transaction holds. A
    /// checkpoint calls it with its gate shut, before it takes the log's end
    /// (`db/checkpoint.rs`). So the records of every change its image holds
    /// come before that end.
    ///
    /// # Errors
    ///
    /// The log's. The checkpoint then fails, and the transaction whose
    /// records could not be written can only roll back.
    pub(crate) fn write_held(&self) -> Result<()> {
        for shard in &*self.pending.shards {
            let open: Vec<(TxId, Arc<TxLog>)> = lock_builtin(&shard.0).iter().map(|(&tx, held)| (tx, Arc::clone(held))).collect();
            for (tx, held) in open {
                held.write(self, tx, None)?;
            }
        }
        Ok(())
    }
}

impl Txn {
    /// Its held records' buffer, made and noted among the database's as it
    /// first holds one.
    fn tx_log(&self, log: &Arc<dyn Log>) -> &Arc<TxLog> {
        self.pending.get_or_init(|| {
            let (bytes, ends) = SPARE.take();
            let made = Arc::new(TxLog {
                log: Arc::clone(log),
                held: Mutex::new(Held { bytes, ends, ..Held::default() }),
                grows: AtomicBool::new(false),
            });
            if let Some(shard) = self.origin.shared.pending.shard(self.id) {
                lock_builtin(shard).insert(self.id, Arc::clone(&made));
            }
            made
        })
    }

    /// Holds `record`, a change it made, to be written to `log` at its
    /// commit. It is noted as the place of the first record of each open
    /// statement, mark and savepoint with none yet. What it holds is
    /// written at once past `HELD_BYTES`. It is also written at once after
    /// it wrote a table whose engine makes its own writes durable, which
    /// the engine may do before the commit.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if its state's lock is poisoned. The log's, if what it
    /// holds was to be written and could not be.
    pub(super) fn hold(&self, log: &Arc<dyn Log>, record: &[u8]) -> Result<()> {
        self.hold_written(log, |out| out.extend_from_slice(record))
    }

    /// As `hold`, of the record `write` appends to the buffer its records
    /// are held in, encoded where it is kept (RULES.md D882). `write`
    /// appends one record and nothing else.
    ///
    /// # Errors
    ///
    /// As `hold`.
    pub(super) fn hold_written(&self, log: &Arc<dyn Log>, write: impl FnOnce(&mut Vec<u8>)) -> Result<()> {
        let tx_log = self.tx_log(log);
        // The bytes held, of a transaction noted growing.
        let grown;
        let full = {
            let mut st = self.state()?;
            let mut held = lock_builtin(&tx_log.held);
            let n = held.base.saturating_add(held.count());
            write(&mut held.bytes);
            let end = held.bytes.len();
            held.ends.push(end);
            st.logged = true;
            if st.logged_at(LogPos::Held(n)) {
                held.wanted.push(n);
            }
            grown = tx_log.grows.load(Ordering::Acquire).then_some(end);
            end > HELD_BYTES || st.forced
        };
        // [DESIGN] RULES.md D1482. Each record held by a transaction noted
        // growing is admitted for every byte held, so a run written before
        // the commit is admitted before it is written, and what a change
        // writes back between two records is bounded (`files/room.rs`).
        if let (Some(bytes), Some(room)) = (grown, self.origin.room()) {
            room.admit_bytes(u64::try_from(bytes).unwrap_or(u64::MAX))?;
        }
        if full {
            let _gate = self.origin.shared.gate.enter();
            tx_log.write(&self.origin.shared, self.id, None)?;
        }
        Ok(())
    }

    /// Holds `record`, a record of what was undone, with no place noted.
    ///
    /// # Errors
    ///
    /// As `hold`.
    pub(super) fn hold_unmarked(&self, log: &Arc<dyn Log>, record: &Record) -> Result<()> {
        let tx_log = self.tx_log(log);
        let full = {
            let mut held = lock_builtin(&tx_log.held);
            record.encode_into(&mut held.bytes);
            let end = held.bytes.len();
            held.ends.push(end);
            end > HELD_BYTES
        };
        if full {
            let _gate = self.origin.shared.gate.enter();
            tx_log.write(&self.origin.shared, self.id, None)?;
        }
        Ok(())
    }

    /// Writes what it holds now, under the gate. It does so before a record
    /// of its own appended apart from them, as a definition's is
    /// (`State::log_definition`), so it counts as reaching the log.
    ///
    /// # Errors
    ///
    /// As `write_with`.
    pub(crate) fn write_held_now(&self) -> Result<()> {
        let Some(tx_log) = self.pending.get() else {
            self.note_reached();
            return Ok(());
        };
        let _gate = self.origin.shared.gate.enter();
        tx_log.write(&self.origin.shared, self.id, None)?;
        lock_builtin(&tx_log.held).reached = true;
        Ok(())
    }

    /// Counts it as having reached the log, as one kept again after a crash
    /// has, its records there before it, or one about to append a record
    /// of its own apart from those it holds. So `reached_log` is false only
    /// of one no record of which was ever appended (RULES.md D4304).
    pub(crate) fn note_reached(&self) {
        if let Some(log) = self.origin.log.as_ref() {
            lock_builtin(&self.tx_log(log).held).reached = true;
        }
    }

    /// \[DESIGN\] RULES.md D1146. Writes what it holds, then apart from it
    /// the record whose bytes are `parts` end to end. The parts are copied
    /// for neither. That record is a load's group, the record of `changes`
    /// rows. It is numbered among its records, as if held, so a place undone
    /// to before it finds it written.
    ///
    /// # Errors
    ///
    /// As `write_with`. The log's, which leave it able only to roll back.
    pub(crate) fn log_parts(&self, parts: &[&[u8]], changes: u64) -> Result<()> {
        let Some(log) = &self.origin.log else { return Ok(()) };
        let shared = &self.origin.shared;
        shared.taking_changes()?;
        let tx_log = self.tx_log(log);
        let _gate = shared.gate.enter();
        tx_log.write(shared, self.id, None)?;
        let n = {
            let mut st = self.state()?;
            let mut held = lock_builtin(&tx_log.held);
            let n = held.base;
            held.base = n.saturating_add(1);
            st.logged = true;
            if st.logged_at(LogPos::Held(n)) {
                held.wanted.push(n);
            }
            n
        };
        let written = log.append_parts(parts);
        let mut held = lock_builtin(&tx_log.held);
        held.reached = true;
        let at = written.inspect_err(|e| {
            held.lost.get_or_insert_with(|| e.clone());
        })?;
        if held.wanted.contains(&n) {
            held.found.push((n, at));
        }
        let first = !held.pinned;
        held.pinned = true;
        drop(held);
        if first {
            shared.first_logged(self.id, at);
        }
        shared.logged.fetch_add(changes, Ordering::Relaxed);
        Ok(())
    }

    /// Writes what it holds and then `last`, its commit record, in one run,
    /// and returns `last`'s position.
    ///
    /// # Errors
    ///
    /// The log's, or that of an earlier write of its records that failed.
    pub(super) fn write_with(&self, log: &Arc<dyn Log>, last: &Record) -> Result<Lsn> {
        let written = self.tx_log(log).write(&self.origin.shared, self.id, Some(last))?;
        written.ok_or_else(|| SqlError::new(Code::Api, "[DESIGN] the log gave no position for the commit record"))
    }

    /// \[DESIGN\] Notes that a statement of it may add to what its
    /// database's files hold, as an INSERT or an UPDATE may, so its writes
    /// to the log are admitted by STORAGE.MAX_BYTES (RULES.md D1482). It is
    /// noted once a statement, and not of a transaction with no log.
    pub(crate) fn mark_growing(&self) {
        if let Some(log) = &self.origin.log {
            self.tx_log(log).grows.store(true, Ordering::Release);
        }
    }

    /// \[DESIGN\] Of a transaction noted growing (`mark_growing`), the
    /// bytes of the records it holds still to be written, which its commit
    /// writes; none of one not (RULES.md D1482).
    pub(crate) fn growing_bytes(&self) -> Option<u64> {
        let tx_log = self.pending.get().filter(|tx_log| tx_log.grows.load(Ordering::Acquire))?;
        Some(u64::try_from(lock_builtin(&tx_log.held).bytes.len()).unwrap_or(u64::MAX))
    }

    /// Whether it wrote a change to the log, or holds one to write.
    pub(crate) fn logged(&self) -> bool {
        self.state().is_ok_and(|st| st.logged)
    }

    /// Whether a record of it may have reached the log, so its end is
    /// logged.
    pub(super) fn reached_log(&self) -> bool {
        self.pending.get().is_some_and(|tx_log| lock_builtin(&tx_log.held).reached)
    }

    /// \[DESIGN\] Whether a write of its records was answered in doubt, so
    /// its commit record may stand and no abort record follows it (RULES.md
    /// D3401).
    pub(super) fn written_in_doubt(&self) -> bool {
        self.pending.get().is_some_and(|tx_log| lock_builtin(&tx_log.held).lost.as_ref().is_some_and(|e| e.code == Code::InDoubt))
    }

    /// \[DESIGN\] RULES.md D1250. Drops every record it holds, as it rolls
    /// back, under the gate its changes were undone under. A checkpoint
    /// writes what open transactions hold with the gate shut. The
    /// transaction is found among them until it is dropped. So records left
    /// here would be written after its rollback, with no abort record after
    /// them.
    pub(super) fn drop_held(&self) {
        let Some(tx_log) = self.pending.get() else { return };
        let mut held = lock_builtin(&tx_log.held);
        let base = held.base;
        held.truncate_from(base);
    }

    /// Drops what it holds from `from`, a place undone to. It returns what
    /// is then to be logged of the records from it.
    pub(super) fn drop_held_from(&self, from: LogPos) -> Undone {
        let Some(tx_log) = self.pending.get() else {
            return match from {
                LogPos::At(at) => Undone::From(at),
                LogPos::Held(_) => Undone::Nothing,
            };
        };
        let mut held = lock_builtin(&tx_log.held);
        let base = held.base;
        match from {
            LogPos::At(at) => {
                held.truncate_from(base);
                Undone::From(at)
            }
            LogPos::Held(n) => {
                // If it is held still, it and what follows go unwritten. If
                // it was written, every record held after it goes unwritten.
                let still = n >= base;
                held.truncate_from(if still { n } else { base });
                let found = held.found.iter().find(|(k, _)| *k == n).map(|&(_, at)| at);
                if still { Undone::Nothing } else { found.map_or(Undone::Unknown, Undone::From) }
            }
        }
    }

    /// Notes in `st` the positions of the written records its places name,
    /// as a statement begins. It then wants only the records the places
    /// left name. So what a write notes stays as few as the places open.
    pub(super) fn settle_places(&self, st: &mut TxState) {
        let Some(tx_log) = self.pending.get() else { return };
        let mut held = lock_builtin(&tx_log.held);
        let found = mem::take(&mut held.found);
        held.wanted.clear();
        for place in st.places() {
            if let Some(LogPos::Held(n)) = *place {
                if let Some(&(_, at)) = found.iter().find(|(k, _)| *k == n) {
                    *place = Some(LogPos::At(at));
                } else {
                    held.wanted.push(n);
                }
            }
        }
    }

    /// Forgets its held records' buffer among the database's, as it ends.
    /// Its buffers, emptied, go to its thread for the next transaction
    /// (RULES.md D882), unless they grew past twice `HELD_BYTES`. It returns
    /// whether its first record was noted as its first, which is then to be
    /// forgotten. That is read as the buffer is marked over, under one lock.
    /// So a write in flight notes a first before this, or none (RULES.md
    /// D1250).
    pub(super) fn forget_held(&self) -> bool {
        let Some(tx_log) = self.pending.get() else { return false };
        if let Some(shard) = self.origin.shared.pending.shard(self.id) {
            lock_builtin(shard).remove(&self.id);
        }
        let (mut bytes, mut ends, pinned) = {
            let mut held = lock_builtin(&tx_log.held);
            held.over = true;
            (mem::take(&mut held.bytes), mem::take(&mut held.ends), held.pinned)
        };
        if bytes.capacity() <= HELD_BYTES.saturating_mul(2) {
            bytes.clear();
            ends.clear();
            SPARE.set((bytes, ends));
        }
        pinned
    }
}

/// The first record an open transaction wrote before its end.
pub(super) struct First {
    /// Its position.
    at: Lsn,
    /// The row changes logged before it.
    logged: u64,
    /// When it was written.
    when: Instant,
}

impl Transactions {
    /// The position of the first record of the oldest open transaction
    /// that wrote one, if any.
    pub(crate) fn oldest_logged(&self) -> Option<Lsn> {
        lock_builtin(&self.firsts).values().map(|first| first.at).min()
    }

    /// Notes that `tx` wrote its first record at `at`.
    pub(crate) fn first_logged(&self, tx: TxId, at: Lsn) {
        let logged = self.logged.load(Ordering::Relaxed);
        lock_builtin(&self.firsts).entry(tx).or_insert(First { at, logged, when: Instant::now() });
    }

    /// The row changes logged since the first record of the oldest open
    /// transaction that wrote one, its own among them, and how long ago it
    /// wrote that record. The log is kept from there.
    pub(crate) fn pinned(&self) -> Option<(u64, Duration)> {
        let firsts = lock_builtin(&self.firsts);
        let oldest = firsts.values().min_by_key(|first| first.at)?;
        Some((self.logged.load(Ordering::Relaxed).saturating_sub(oldest.logged), oldest.when.elapsed()))
    }
}
