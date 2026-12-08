//! \[DESIGN\] What transactions write to the database's log (RULES.md D25).
//! Each row change is encoded as it is made, with its images, and held
//! until the transaction commits, when its records and its commit record
//! are written together (`txn/pending.rs`, D470), or until a checkpoint
//! writes an open transaction's records first. A failed statement's
//! changes are marked undone. The transaction's end is written too. A
//! transaction commits when its commit record is durable, as `sync` of it
//! returns. Definitions changed outside the transactions of sessions
//! (settings, users, schemas, indexes) are logged and synced before they
//! are published.
//!
//! \[DESIGN\] A failed sync of the log stops the database's changes
//! (RULES.md D25). What the log held may be lost, and a later sync may
//! succeed without it, as some systems forget a failed write once they
//! report it. So from the first failure nothing that writes the log is
//! accepted. That covers a row change, the commit of a transaction that
//! wrote, a definition, and a checkpoint, whose image would claim what is
//! not durable. Reads, rollbacks and the commits of transactions that wrote
//! nothing go on. The transaction whose commit record's sync failed is in
//! doubt, and its session is told (SQLCODE -922). It never becomes durable,
//! so no snapshot counts it (RULES.md D441). Opening the database again
//! recovers it from what its log holds, and commits it if its commit
//! record is there.
//!
//! \[DESIGN\] A commit that does not wait for the log (LOG.COMMIT_SYNC OFF)
//! is noted unsynced, with its log and position, until a sync of that log
//! through it. The log's sync job (`db/log_sync.rs`) syncs it within
//! LOG.SYNC_AFTER_MS, unless another sync does first (RULES.md D25).
//!
//! The in-memory undo log stays. It undoes statements and transactions,
//! and the index entries the log does not hold. The log's before-images
//! are for recovery's undo (RULES.md D25).

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::durable::commit_unwritten;
use super::pending::Undone;
use super::{LogPos, NO_TRANSACTION, Persistence, Policy, Timestamp, Transactions, Txn};
use crate::catalog::QualifiedName;
use crate::db::State;
use crate::disk::encoding::Pipeline;
use crate::error::{Code, Result, SqlError, SqlState};
use crate::log::record::{Change, Record};
use crate::log::sealed;
use crate::log::{Log, Lsn};
use crate::storage::RowId;
use crate::sync::lock_builtin;

/// \[DESIGN\] What holds a database's changes as it stands in a group of
/// replicas (RULES.md D57, `db/standby.rs`). A row change, the commit of a
/// transaction that wrote, a definition or a checkpoint is refused, as a
/// failed sync refuses them. Reads and rollbacks go on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Held {
    /// It follows a log another replica writes, until it is promoted.
    Following,
    /// It served as primary and was deposed, until it is opened again.
    Deposed,
    /// \[EXTENSION\] Its replica was removed from the group by
    /// reconfiguration (RULES.md D57). It serves nothing, not even reads,
    /// until the operator stops it.
    Retired,
    /// \[DESIGN\] Its log was lost, so it serves nothing, not even reads, until it takes its group's state (RULES.md D3806).
    Awaiting,
}

impl Held {
    /// The error a change is refused with. It is SQLCODE -917, as for a
    /// change in a READ ONLY transaction [ISO/IEC 9075:1992 §13.6-§13.10
    /// GR1]. \[EXTENSION\] A retired database's is SQLSTATE TBR04, apart
    /// from a backup's 25000, so a client tells a member removed from one
    /// not serving as primary (RULES.md D3331).
    pub(crate) fn refusal(self) -> SqlError {
        let why = match self {
            Held::Following => "the database follows a log another replica writes, so it takes changes only once it is promoted",
            Held::Deposed => "the database was deposed as primary, so it takes no change until it is opened again",
            Held::Retired => "the database's replica was removed from its group, so it serves nothing until the server is stopped",
            Held::Awaiting => "the database's log was lost, so it serves nothing until it takes its group's state (RULES.md D3806)",
        };
        let refused = SqlError::new(Code::TransactionState, format!("[DESIGN] RULES.md D57: {why}"));
        if self == Held::Retired { refused.with_state(SqlState::REMOVED) } else { refused }
    }
}

impl Transactions {
    /// Whether the database takes changes. It does not once it was stopped
    /// by a sync of its log that failed, an abort record that could not be
    /// appended, or a transaction that could not be ended (`stop_changes`).
    /// Nor does it while it is held (`Held`).
    ///
    /// # Errors
    ///
    /// SQLCODE -915 naming the failure, once one did. SQLCODE -919,
    /// SQLSTATE 08006, a connection lost, once its log refused a record
    /// as the replica took none, so the client connects again (RULES.md
    /// D1618). SQLCODE -917 while it is held.
    pub(crate) fn taking_changes(&self) -> Result<()> {
        if self.stopping.load(Ordering::Acquire) {
            let kept = lock_builtin(&self.stopped).clone();
            let cause = kept.as_ref().map_or_else(String::new, SqlError::described);
            let why = format!("[DESIGN] the database takes no change until it is opened again and recovered: {cause}");
            return Err(match kept.filter(|e| e.code == Code::Connection) {
                Some(lost) => SqlError::new(Code::Connection, why).with_state(lost.sqlstate()),
                None => SqlError::new(Code::Io, why),
            });
        }
        self.held().map_or(Ok(()), |held| Err(held.refusal()))
    }

    /// \[DESIGN\] Stops the database taking changes, for `e`. That is a
    /// sync of its log that failed, after which a sync tried again may
    /// succeed without what the failed one lost. Or it is an abort record
    /// that could not be appended (RULES.md D25, D1258), or a transaction
    /// dropped before its end that could not be rolled back (RULES.md
    /// D1259). The first failure is the one kept, and no commit is durable
    /// from then on (RULES.md D441).
    pub(crate) fn stop_changes(&self, e: &SqlError) {
        lock_builtin(&self.stopped).get_or_insert_with(|| e.clone());
        self.stopping.store(true, Ordering::Release);
        self.halt();
    }

    /// What holds the database's changes beside a failed sync, if anything
    /// does (RULES.md D57). Every statement asks, so while nothing holds
    /// them it reads `holding` alone, which `hold` stores as it sets
    /// `held`, and locks no mutex every session shares (RULES.md D3713).
    pub(crate) fn held(&self) -> Option<Held> {
        self.holding.load(Ordering::Acquire).then(|| *lock_builtin(&self.held)).flatten()
    }

    /// Holds the database's changes for `held`, or, for none, takes them
    /// again.
    pub(crate) fn hold(&self, held: Option<Held>) {
        let mut slot = lock_builtin(&self.held);
        *slot = held;
        self.holding.store(held.is_some(), Ordering::Release);
    }

    /// Syncs `log` through `lsn`, if the database takes changes. A failure
    /// stops it taking them.
    ///
    /// # Errors
    ///
    /// As `taking_changes`, and the log's.
    pub(crate) fn sync(&self, log: &dyn Log, lsn: Lsn) -> Result<()> {
        self.sync_reaching(log, lsn).map(|_| ())
    }

    /// As `sync`, and returns the position before which every record of
    /// `log` is now durable, past `lsn` (`Log::sync_reached`).
    ///
    /// # Errors
    ///
    /// As `sync`.
    pub(super) fn sync_reaching(&self, log: &dyn Log, lsn: Lsn) -> Result<Lsn> {
        self.taking_changes()?;
        self.sync_appended(log, lsn)
    }

    /// \[EXTENSION\] As `sync_reaching`, of the record at `lsn` appended
    /// while the database took changes, whatever holds them since. A
    /// reconfiguration's record is the last of its group's epoch, and the
    /// database is deposed once the group commits it, which may be before
    /// this sync begins (RULES.md D57).
    ///
    /// # Errors
    ///
    /// The log's.
    pub(crate) fn sync_appended(&self, log: &dyn Log, lsn: Lsn) -> Result<Lsn> {
        let reached = log.sync_reached(lsn).inspect_err(|e| self.stop_changes(&sync_failed(e)))?;
        // Every record before `reached` is durable, the unsynced commits
        // among them too (RULES.md D410).
        self.synced(log, reached.max(lsn));
        // The record at `lsn` is durable, whatever a log claims.
        Ok(reached.max(Lsn(lsn.0.saturating_add(1))))
    }

    /// Notes the commit record at `lsn` of `log` written and not synced.
    /// The unsynced commits noted then reach through it. A commit record
    /// follows a change of its transaction, so its position is never 0. A
    /// log set in place of the one noted (`Database::set_log`) takes its
    /// place, and the other is synced only as its host syncs it.
    fn note_unsynced(&self, log: &Arc<dyn Log>, lsn: Lsn) {
        let mut unsynced = lock_builtin(&self.unsynced);
        if let Some(noted) = unsynced.as_mut().filter(|u| same_log(&u.log, &**log)) {
            noted.through = noted.through.max(lsn);
        } else {
            *unsynced = Some(Unsynced { log: Arc::clone(log), through: lsn, asked: false });
        }
    }

    /// Forgets the unsynced commits a sync of `log` through `lsn` made
    /// durable. It forgets all or none.
    fn synced(&self, log: &dyn Log, lsn: Lsn) {
        let mut unsynced = lock_builtin(&self.unsynced);
        if unsynced.as_ref().is_some_and(|u| same_log(&u.log, log) && u.through <= lsn) {
            *unsynced = None;
        }
    }

    /// Whether the log's sync job is to be asked for. It is if commits wait
    /// unsynced and it was not asked for them yet. It is then noted asked.
    pub(crate) fn ask_sync(&self) -> bool {
        lock_builtin(&self.unsynced).as_mut().is_some_and(|u| !std::mem::replace(&mut u.asked, true))
    }

    /// \[DESIGN\] Whether the log of the unsynced commits holds records
    /// in memory before it writes them (RULES.md D921).
    pub(crate) fn unsynced_buffered(&self) -> bool {
        lock_builtin(&self.unsynced).as_ref().is_some_and(|u| u.log.buffers())
    }

    /// \[DESIGN\] The log of the unsynced commits, to be asked to write the
    /// records it holds in memory (RULES.md D921). They stay noted unsynced,
    /// and a commit written from now asks for the job again.
    pub(crate) fn unwritten(&self) -> Option<Arc<dyn Log>> {
        lock_builtin(&self.unsynced).as_mut().map(|u| {
            u.asked = false;
            Arc::clone(&u.log)
        })
    }

    /// The log of the unsynced commits and the last one's position, to be
    /// synced. They are no longer noted, and a commit written after is
    /// noted anew.
    pub(crate) fn take_unsynced(&self) -> Option<(Arc<dyn Log>, Lsn)> {
        lock_builtin(&self.unsynced).take().map(|u| (u.log, u.through))
    }

    /// The highest timestamp below which every commit has ended.
    pub(crate) fn stable(&self) -> Timestamp {
        self.clock.stable()
    }

    /// The failure that stopped the database's changes, if one did.
    pub(crate) fn stopped_by(&self) -> Option<SqlError> {
        lock_builtin(&self.stopped).clone()
    }
}

/// \[DESIGN\] The failure kept as `e`, a sync of the log, stops the
/// database's changes (RULES.md D441).
fn sync_failed(e: &SqlError) -> SqlError {
    let why = format!("[DESIGN] a sync of the log failed, so the database takes no change until it is opened again: {}", e.described());
    kept_as(e, why)
}

/// \[DESIGN\] `e`, a failure of the log, kept as it stops the database's
/// changes, saying `why`. It keeps `e`'s SQLCODE and SQLSTATE, so a record
/// refused as a connection lost is told so to each change after (RULES.md
/// D1618).
fn kept_as(e: &SqlError, why: String) -> SqlError {
    SqlError::new(e.code, why).with_state(e.sqlstate())
}

/// \[DESIGN\] Commits written to a log and not yet synced.
pub(crate) struct Unsynced {
    /// The log.
    log: Arc<dyn Log>,
    /// The position of the last commit record.
    through: Lsn,
    /// Whether the log's sync job was asked for them.
    asked: bool,
}

/// Whether `a` and `b` are one log.
fn same_log(a: &Arc<dyn Log>, b: &dyn Log) -> bool {
    std::ptr::addr_eq(Arc::as_ptr(a), std::ptr::from_ref(b))
}

impl Txn {
    /// Holds `change`, made by this transaction, for its log, if it has
    /// one. It is written with its commit record, or before, as
    /// `txn/pending.rs` says.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 once a sync of the log failed. The log's, if it cannot
    /// append the records held. The statement then fails and is undone.
    /// SQLCODE -900 if a row the change carries is past what a record holds
    /// (`Record::sized`).
    pub(crate) fn log_change(&self, change: Change) -> Result<()> {
        self.log_sealed(change, None)
    }

    /// As `log_change`, with the record sealed through `seal`'s pipeline for
    /// its row, if given (`log/sealed.rs`). That is for a row change of a
    /// table with encodings.
    ///
    /// # Errors
    ///
    /// As `log_change`, and the seal's.
    pub(crate) fn log_sealed(&self, change: Change, seal: Option<(&Pipeline, RowId)>) -> Result<()> {
        let Some(log) = &self.origin.log else { return Ok(()) };
        self.origin.shared.taking_changes()?;
        let record = Record { tx: self.id, change };
        record.sized()?;
        match seal {
            Some((pipeline, row)) => self.hold(log, &sealed::seal(&record, row, pipeline)?),
            None => self.hold_written(log, |out| record.encode_into(out)),
        }
    }

    /// \[EXTENSION\] Holds `bytes`, the record of `changes` row changes as
    /// `Record::encode` gives it, for its log, if it has one. The record is
    /// made from rows as they are held (`record::insert_rows_record`,
    /// RULES.md D530). Each change counts toward the next checkpoint, the
    /// record's first once it is written and the rest now.
    ///
    /// # Errors
    ///
    /// As `log_change`.
    pub(crate) fn log_encoded(&self, bytes: &[u8], changes: u64) -> Result<()> {
        self.log_written(changes, |out| out.extend_from_slice(bytes))
    }

    /// \[DESIGN\] (RULES.md D882) As `log_encoded`, of the record `write`
    /// appends to the buffer its records are held in. So a row change is
    /// encoded where it is kept, with no vector of its own. `write` is not
    /// called if it has no log. It appends one record, as `Record::encode`
    /// gives it, and nothing else.
    ///
    /// # Errors
    ///
    /// As `log_change`.
    pub(crate) fn log_written(&self, changes: u64, write: impl FnOnce(&mut Vec<u8>)) -> Result<()> {
        let Some(log) = &self.origin.log else { return Ok(()) };
        self.origin.shared.taking_changes()?;
        self.hold_written(log, write)?;
        self.origin.shared.logged.fetch_add(changes.saturating_sub(1), Ordering::Relaxed);
        Ok(())
    }

    /// Leaves the transaction able only to roll back, for the reason `why`.
    /// Its definitions changed in a way a statement's undoing does not take
    /// back.
    pub(crate) fn doom(&self, why: &'static str) {
        lock_builtin(&self.state).doomed.get_or_insert(why);
    }

    /// Marks the current statement's changes undone in the log, if it wrote
    /// any. If that cannot be written, the log would show changes that were
    /// canceled as made, so the transaction can then only roll back.
    pub(super) fn statement_undone(&self) {
        let from = lock_builtin(&self.state).statement_from.take();
        self.undone_from(from, "a statement's changes were undone but could not be logged as undone");
    }

    /// Drops the records held from `from`, a place undone to. It holds the
    /// record that cancels those from it already written, if any. So a
    /// place whose records were all held leaves none (`txn/pending.rs`). If
    /// that cannot be done, the log would show changes that were canceled
    /// as made. So the transaction can then only roll back, for the reason
    /// `why`.
    pub(super) fn undone_from(&self, from: Option<LogPos>, why: &'static str) {
        let (Some(log), Some(from)) = (&self.origin.log, from) else { return };
        let held = match self.drop_held_from(from) {
            Undone::Nothing => Ok(()),
            Undone::From(from) => self.hold_unmarked(log, &Record { tx: self.id, change: Change::StatementUndone { from } }),
            Undone::Unknown => Err(SqlError::new(Code::Api, "[DESIGN] the place undone to is not known")),
        };
        if held.is_err() {
            lock_builtin(&self.state).doomed.get_or_insert(why);
        }
    }

    /// Sets whether its commit waits for its commit record to be synced, as
    /// its session's LOG.COMMIT_SYNC says as it commits.
    pub(crate) fn set_sync_commit(&self, sync: bool) {
        self.sync_commit.store(sync, Ordering::Relaxed);
    }

    /// Writes the commit record, at commit timestamp `at`, if the
    /// transaction logged a change. It returns the record's position, to
    /// sync once its locks are released (`sync_commit`), or none to sync.
    /// If its session's LOG.COMMIT_SYNC is OFF (`set_sync_commit`), the
    /// record is noted unsynced instead and none is returned. The log's next
    /// sync then syncs it, of a later commit, a definition, a checkpoint or
    /// the log's sync job, since each syncs every record before its own.
    /// Until then a failure of the system loses it. Recovery then undoes the
    /// transaction, and every one committed after it whose record is lost
    /// with it. The commit record's position is the order of commits
    /// (RULES.md D25).
    ///
    /// # Errors
    ///
    /// SQLCODE -913 if the commit record could not be written, so the
    /// transaction must roll back instead. SQLCODE -922 if the log answered
    /// its write in doubt, so it may stand (RULES.md D3401).
    pub(super) fn append_commit(&self, at: Timestamp, wall: i64) -> Result<Option<Lsn>> {
        let logged = self.state()?.logged;
        let Some(log) = self.origin.log.as_ref().filter(|_| logged) else { return Ok(None) };
        let refused =
            |why: String| SqlError::new(Code::CommitFailed, format!("[X3.135-1986 §8.2] {why}, so the transaction was rolled back"));
        self.origin.shared.taking_changes().map_err(|e| refused(e.described()))?;
        // [DESIGN] RULES.md D1500, D1501. Noted before its floor is read, so
        // a commit with no record that misses this sees a floor past it.
        let clock = &self.origin.shared.clock;
        clock.appending(at);
        let record = Record { tx: self.id, change: Change::Commit { at, wall, floor: clock.stable(), global: self.global() } };
        // [DESIGN] RULES.md D470. Its held records and the commit record go in one write.
        let lsn = self.write_with(log, &record).map_err(|e| commit_unwritten(&e, refused))?;
        // [DESIGN] RULES.md D194. Its position is told for the client's read-after.
        self.stop.served().committed_at(lsn.0);
        if !self.sync_commit.load(Ordering::Relaxed) {
            self.origin.shared.note_unsynced(log, lsn);
            return Ok(None);
        }
        Ok(Some(lsn))
    }

    /// Syncs the commit record `append_commit` wrote at `lsn`, of the
    /// commit at `at`, with the commits waiting for a sync beside it
    /// (`group.rs`). That is the moment the transaction commits, when it is
    /// marked durable (RULES.md D25, D441).
    ///
    /// # Errors
    ///
    /// SQLCODE -922 if the sync failed, so the transaction is in doubt.
    pub(super) fn sync_commit(&self, lsn: Lsn, at: Timestamp) -> Result<()> {
        let Some(log) = self.origin.log.as_ref() else {
            self.origin.shared.clock.end_syncs(std::iter::once(at));
            return Ok(());
        };
        // [DESIGN] RULES.md D520. It is shown waiting for I/O while it syncs.
        self.stop.activity().waits_for_io();
        let synced = self.origin.shared.sync_in_group(log, lsn, at);
        self.stop.activity().woke();
        synced.map_err(|e| {
            SqlError::new(
                Code::InDoubt,
                format!(
                    "[DESIGN] the commit record could not be synced, so whether the transaction committed is known only once the database is opened again and recovered from its log; until then no other session sees its changes: {}",
                    e.described()
                ),
            )
            .with_state(SqlState::TRANSACTION_RESOLUTION_UNKNOWN)
        })
    }

    /// Drops the records it holds, which go unwritten, and writes the abort
    /// record, if a record of the transaction may have reached the log.
    /// Both are done under the gate its rollback undid its changes under,
    /// so no checkpoint writes a record of it after (`Txn::drop_held`,
    /// RULES.md D1250).
    ///
    /// The abort record is not synced. The sync of any later commit makes
    /// it durable first, being before it in the log. A crash that loses it
    /// loses every commit after it. So recovery, which undoes a transaction
    /// with no end record, undoes this one before anything was committed
    /// over its rows. A failed append stops the database's changes until it
    /// is opened again and recovered (`Transactions::stop_changes`, RULES.md
    /// D1258).
    ///
    /// It is not written while the database is held (`Held`). A deposed
    /// database's log is its replica's, which may serve again in a later
    /// view for the database opened again (RULES.md D57). The primary
    /// promoted there aborts each transaction its log leaves open. Nor is it
    /// written after its records' write was answered in doubt (RULES.md D3401).
    ///
    /// \[DESIGN\] It names the commit timestamp the transaction took, if a
    /// participant refused its commit or its commit record could not be
    /// written (RULES.md D1501). A transaction with no record in the log
    /// writes one only if a following database may wait on that timestamp
    /// (`Clock::uncovered`).
    pub(super) fn log_abort(&self) {
        self.drop_held();
        let abandoned = lock_builtin(&self.state).abandoned;
        let named = abandoned != 0 && self.origin.shared.clock.uncovered(abandoned);
        if (self.reached_log() || named) && !self.written_in_doubt() {
            self.append_abort(abandoned);
        }
    }

    /// \[DESIGN\] Its commit at `at` has ended, committed with no commit
    /// record, as it logged no change (RULES.md D1501). An abort record
    /// names `at` if a following database may wait on it
    /// (`Clock::uncovered`).
    pub(super) fn cover_unrecorded(&self, at: Timestamp) {
        let recorded = lock_builtin(&self.state).logged;
        if !recorded && self.origin.log.is_some() && self.origin.shared.clock.uncovered(at) {
            self.append_abort(at);
        }
    }

    /// Appends its abort record, naming the commit timestamp `at` it took
    /// and committed nothing the log holds at, 0 for none, unless the
    /// database is held or its changes stopped, as recovery undoes it then
    /// (D3822). A failed append stops its changes, but for one refused as a
    /// connection lost of a transaction with no record in the log (D2938).
    fn append_abort(&self, at: Timestamp) {
        let shared = &self.origin.shared;
        if shared.held().is_some() || shared.stopping.load(Ordering::Acquire) {
            return;
        }
        let Some(log) = self.origin.log.as_ref() else { return };
        let appended = log.append(&Record { tx: self.id, change: Change::Abort { at } }.encode());
        if let Ok(lsn) = appended {
            lock_builtin(&self.state).aborted = Some(lsn);
        }
        if let Err(e) = appended {
            // [DESIGN] RULES.md D2938. Refused as its replica takes no
            // record between views or epochs, the abort of a transaction
            // with no record in the log leaves nothing open there, and the
            // next record any primary appends covers its timestamp.
            if e.code == Code::Connection && !self.reached_log() {
                return;
            }
            let why = format!(
                "[DESIGN] the abort record of a transaction rolled back could not be appended after its records: {}",
                e.described()
            );
            shared.stop_changes(&kept_as(&e, why));
        }
    }
}

impl State {
    /// Writes `change` to the log and syncs it. It is a change of
    /// definitions made outside any transaction, or by `tx`, a transaction
    /// of its own, as an index's is (`db/indexes.rs`). It is called before
    /// the change is published, so a definition the log does not hold is
    /// never published.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 once a sync of the log failed. The log's, if it cannot
    /// append or sync the record.
    pub(crate) fn log_definition(&mut self, tx: Option<&Txn>, change: Change) -> Result<()> {
        let Some(log) = &self.log else { return Ok(()) };
        self.tx.taking_changes()?;
        // A transaction's records held go first, so they keep their order.
        if let Some(tx) = tx {
            tx.write_held_now()?;
        }
        let record = Record { tx: tx.map_or(NO_TRANSACTION, |t| t.id), change };
        record.sized()?;
        let lsn = self.tx.appended(self.tx.defining(tx.is_none(), || log.append(&record.encode())))?;
        self.tx.sync(&**log, lsn)
    }
}

impl Txn {
    /// Whether its log keeps records across a crash.
    fn durable_log(&self) -> bool {
        self.origin.log.as_ref().is_some_and(|log| log.capabilities().durable)
    }
}

impl State {
    /// Refuses, before a write to `table`, what the `Strict` policy refuses
    /// (RULES.md D25). The table's engine's data survives a crash as
    /// `persistence` says. A `Forced` engine's writes need a durable log, to
    /// undo a transaction a crash interrupted. A `None` engine's writes are
    /// refused when the log is durable, since its data could not be. A
    /// transaction writing an `External` engine's table writes no other,
    /// since the database cannot commit both atomically. A temporary table's
    /// instance keeps nothing across a crash, as it should [ISO/IEC
    /// 9075:1992 §4.9].
    ///
    /// # Errors
    ///
    /// SQLCODE -912 if the policy refuses the write. SQLCODE -910 if its
    /// state's lock is poisoned.
    pub(super) fn check_persistence(&self, tx: &Txn, table: &QualifiedName, persistence: Persistence) -> Result<()> {
        if self.catalog.table(table).is_some_and(|t| t.temporary.is_some()) {
            return Ok(());
        }
        let external = persistence == Persistence::External;
        let mut st = tx.state()?;
        if self.policy() == Policy::Strict {
            let durable = tx.durable_log();
            let mixed = st.first_write_external.is_some_and(|first| first != external);
            let why = if persistence == Persistence::Forced && !durable {
                "its engine makes its writes durable itself, but the log is not durable, so a transaction a crash interrupts could not be undone"
            } else if persistence == Persistence::None && durable {
                "its engine keeps nothing across a crash, but the log is durable, so its data could not be"
            } else if mixed {
                "the transaction writes a table of an engine with its own durability and a table of another, which cannot commit atomically"
            } else {
                ""
            };
            if !why.is_empty() {
                return Err(SqlError::new(
                    Code::Policy,
                    format!("[X3.135-1986 §4.16] {table} cannot be written: {why}, and the transaction policy is Strict"),
                ));
            }
        }
        // Recorded only once the write is allowed.
        st.first_write_external.get_or_insert(external);
        st.forced |= persistence == Persistence::Forced;
        Ok(())
    }

    /// Whether changes to a table of an engine of `persistence` are logged.
    /// They are for the engines the database recovers by redoing or
    /// undoing them.
    pub(crate) fn logs_changes(persistence: Persistence) -> bool {
        matches!(persistence, Persistence::Logged | Persistence::Forced)
    }
}
