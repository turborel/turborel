//! The ends of transactions [X3.135-1986 §8.2, §8.9] (RULES.md D25, D29).
//! Commit is two-phase across the participants at one timestamp, or at the
//! snapshot for a transaction that wrote nothing. Rollback undoes every
//! change. The garbage collection of versions that follows either is in
//! `collect.rs`.

use std::collections::BTreeSet;
use std::mem;
use std::sync::atomic::Ordering;

use super::durable::Committing;
use super::{Joined, Timestamp, Transactions, Txn, UndoFailure};
use crate::catalog::QualifiedName;
use crate::db::State;
use crate::error::{Code, Result, SqlError, SqlState};
use crate::log::Lsn;
use crate::memory::Undoing;
use crate::sync::lock_builtin;

/// A commit under way, its record's position if it wrote one, and the
/// time it took (`State::commit_appended`).
type Appended<'a> = (Committing<'a>, (Option<Lsn>, i64));
/// A commit refused, and the commit timestamp it took, 0 for none.
type Refused = (SqlError, Timestamp);

impl State {
    /// [X3.135-1986 §8.2 GR1, GR3] Terminates the transaction and commits
    /// its changes, two-phase across the participants at one commit
    /// timestamp. Its commit record is written between the phases. Then its
    /// locks are released and the record is synced, which is the moment it
    /// commits (RULES.md D25, D441). It returns once its commit is durable,
    /// so its session's next snapshot counts it. If a participant refuses,
    /// or the commit record cannot be written, the whole transaction is
    /// rolled back instead.
    ///
    /// # Errors
    ///
    /// As for rollback. SQLCODE -922 if the commit record was written but
    /// it, or one before it, could not be synced. The transaction is then in
    /// doubt and never durable, so no snapshot counts it. The caller keeps
    /// that until the database is dropped. Recovery commits it if the log
    /// holds its commit record (RULES.md D25).
    pub(crate) fn commit(&self, tx: &Txn) -> Result<()> {
        self.commit_publishing(tx, &mut |_| Ok(()))
    }

    /// `commit`, running `publish` with the commit timestamp once the
    /// transaction has committed. It runs before any snapshot counts the
    /// commit and still under the gate, so the transaction's definitions are
    /// published with its rows (`db/ddl.rs`). It is not run if the
    /// transaction rolls back instead.
    ///
    /// # Errors
    ///
    /// As for `commit`. The error of `publish`, with the transaction
    /// committed.
    pub(crate) fn commit_publishing(&self, tx: &Txn, publish: &mut dyn FnMut(Timestamp) -> Result<()>) -> Result<()> {
        self.commit_recording(tx, publish, (&mut false, false, false))
    }

    /// `commit_publishing`, which also sets `recorded` once the transaction
    /// may have committed: its commit record was appended, or of an
    /// anchor's branch its append was answered in doubt, or it committed
    /// with nothing to record. It is left unset if the commit was refused
    /// before its record was written, as an anchor keeps no decision of a
    /// transaction then (RULES.md D4235). Such a commit rolls back, unless
    /// `kept`, a branch prepared here, which stays prepared, the database
    /// taking no change from then (RULES.md D4236). An anchor's branch,
    /// `prepared` and not kept, ends as `rollback_prepared` ends one, held
    /// in doubt unless its abort record is durable (RULES.md D4304).
    ///
    /// # Errors
    ///
    /// As for `commit_publishing`.
    pub(crate) fn commit_recording(
        &self,
        tx: &Txn,
        publish: &mut dyn FnMut(Timestamp) -> Result<()>,
        (recorded, kept, prepared): (&mut bool, bool, bool),
    ) -> Result<()> {
        // A load under way is ended before it commits (RULES.md D532).
        self.end_load(tx)?;
        let (joined, wrote) = {
            let mut st = tx.state()?;
            // [DESIGN] RULES.md D922. Its participants are taken, not
            // copied. One that wrote is given them back for its rollback
            // if the commit fails. One that only read is done with them.
            // [EXTENSION] One that logged a record though it wrote no row,
            // as an anchor's branch that prepared does, ends with a commit
            // record, which is its transaction's decision (RULES.md D4238).
            (mem::take(&mut st.joined), st.wrote || st.logged)
        };
        if !wrote {
            let read = Self::commit_read(tx, &joined);
            *recorded = read.is_ok();
            return read;
        }
        // The commit record and the versions stamped are one change to a
        // checkpoint.
        let gate = self.tx.gate.enter();
        // This is under the gate. So an index published shut is either seen
        // here, or published after this commit, which it then counts.
        let validated = tx.check_committable().map_err(|e| (e, 0)).and_then(|()| self.commit_appended(tx, &joined));
        match validated {
            Ok((committing, (lsn, now))) => {
                *recorded = true;
                // Phase 2 uses storages already found, so it cannot fail part
                // way. Each engine makes the changes committed at once, as
                // the row store does with one store (RULES.md D440).
                for participant in &joined {
                    participant.storage.commit(tx.id, committing.at);
                }
                // When each table it wrote last changed (RULES.md D522).
                tx.stamp_written(now);
                let at = committing.at;
                let published = publish(at);
                // The commit has reached every engine. It has ended, and is
                // durable once its record is synced.
                drop(committing);
                // [DESIGN] RULES.md D1501. A commit that wrote no commit
                // record names its timestamp in an abort record, if a
                // following database may wait on it.
                tx.cover_unrecorded(at);
                // [DESIGN] RULES.md D441. Its locks go before the sync, so
                // the next writer of its rows goes on at once. A branch
                // prepared here keeps them until its record is durable, as
                // the log holds it prepared until then (RULES.md D4304).
                if !kept {
                    tx.release();
                }
                // [DESIGN] RULES.md D440. The versions are stamped in place
                // once its locks are released. That is before the gate lets
                // a checkpoint capture the pages, whose record syncs this
                // one's.
                for participant in &joined {
                    participant.storage.settle(tx.id);
                }
                drop(gate);
                let durable = self.durable_releasing(tx, (lsn, at), kept);
                self.collect_ended(tx, &joined);
                durable.and(published)
            }
            Err((e, abandoned)) => {
                drop(gate);
                {
                    let mut st = tx.state()?;
                    st.joined = joined;
                    st.abandoned = abandoned;
                }
                self.commit_refused(tx, e, (recorded, kept, prepared))
            }
        }
    }

    /// The end of `tx`, whose commit was refused with `e` before its record
    /// was written or as its append was answered, as `commit_recording`
    /// says of `recorded`, `kept` and `prepared`.
    ///
    /// # Errors
    ///
    /// `e`, or the rollback's.
    fn commit_refused(&self, tx: &Txn, e: SqlError, (recorded, kept, prepared): (&mut bool, bool, bool)) -> Result<()> {
        if kept && !*recorded {
            // [EXTENSION] A branch prepared here promised to commit
            // as its anchor decides, so it is not rolled back. It
            // stays as it was, its locks held, and the database
            // takes no change until it is opened again and its
            // recovery keeps the branch (RULES.md D4236).
            self.tx.stop_changes(&e);
            return Err(e);
        }
        // [EXTENSION] RULES.md D4304. An anchor's commit record whose
        // append was answered in doubt may stand, so the anchor keeps
        // its branch undecided and tells no branch it rolled back.
        // Its changes are stopped, so no abort record follows it.
        if prepared && e.code == Code::InDoubt {
            *recorded = true;
        }
        // An anchor's branch lets its locks go only once its abort
        // record is durable after its prepare record. Else it stays
        // held in doubt until the database is opened again, and its
        // recovery, finding no commit record, rolls it back, as
        // presumed abort reads the log.
        self.rollback_logged(tx, prepared)?;
        // The transaction was rolled back, so a conflict is a
        // serialization failure [ISO/IEC 9075:1992 §22.1].
        tx.replied(Err(if e.code == Code::Conflict { e.with_state(SqlState::SERIALIZATION_FAILURE) } else { e }))
    }

    /// \[DESIGN\] The commit of `tx`, which changed nothing. It read one
    /// committed state, its snapshot, and is serializable there. So no
    /// engine need check its reads, and it takes no commit timestamp
    /// (RULES.md D29). It collects nothing and notes no table for
    /// maintenance. A read that makes maintenance wanted is told of by the
    /// table's engine (`spill/asks.rs`, RULES.md D1212).
    fn commit_read(tx: &Txn, joined: &[Joined]) -> Result<()> {
        for participant in joined {
            participant.storage.commit(tx.id, tx.snapshot());
        }
        tx.release();
        // [DESIGN] RULES.md D441. What it read past its snapshot is durable
        // before it says it committed.
        tx.replied(Ok(()))
    }

    /// \[DESIGN\] Syncs the commit record of `tx`, committed at `at`, at
    /// `lsn` if it has one to sync. It returns once every commit up to `at`
    /// is durable, so its session's next snapshot counts it (RULES.md D29,
    /// D441). The thread's host is told the wait for a sync, as the
    /// transaction holds no lock and runs nothing until it ends (RULES.md
    /// D3830).
    ///
    /// # Errors
    ///
    /// SQLCODE -922 if its sync, or one before, failed, so it is in doubt.
    /// Syncs the abort record `tx` appended, of a branch whose prepare
    /// record the log may hold, before it lets its locks go (RULES.md
    /// D4304).
    ///
    /// # Errors
    ///
    /// SQLCODE -922 if no abort record was appended or its sync failed. The
    /// database then takes no change until it is opened again.
    fn abort_durable(&self, tx: &Txn) -> Result<()> {
        let Some(log) = tx.origin.log.as_ref() else { return Ok(()) };
        // None was appended while the database is held or its changes
        // stopped, as a write answered in doubt stops them (D3401, D3822).
        let aborted = lock_builtin(&tx.state).aborted;
        let synced = match aborted {
            Some(lsn) => self.tx.sync(&**log, lsn),
            // [EXTENSION] RULES.md D4304. No record of it was ever appended,
            // so the log holds it neither prepared nor at all, and it ends
            // with no abort record, as recovery would find nothing of it.
            None if !tx.reached_log() => Ok(()),
            None => Err(SqlError::new(Code::Io, "no abort record was appended, as the database takes no change")),
        };
        synced.map_err(|e| {
            let why = format!(
                "[EXTENSION] RULES.md D4304: the abort record of a branch prepared here is not durable, so it stays prepared with its locks until the database is opened again and its recovery asks the anchor: {}",
                e.described()
            );
            self.tx.stop_changes(&SqlError::new(Code::Io, why.clone()));
            SqlError::new(Code::InDoubt, why).with_state(SqlState::TRANSACTION_RESOLUTION_UNKNOWN)
        })
    }

    /// `durable`, after which a branch prepared here, `kept`, lets its
    /// locks go once its record is durable (RULES.md D4304).
    fn durable_releasing(&self, tx: &Txn, (lsn, at): (Option<Lsn>, Timestamp), kept: bool) -> Result<()> {
        let durable = self.durable(tx, lsn, at);
        if kept && durable.is_ok() {
            tx.release();
        }
        durable
    }

    fn durable(&self, tx: &Txn, lsn: Option<Lsn>, at: Timestamp) -> Result<()> {
        let Some(lsn) = lsn else { return self.tx.wait_durable(at) };
        crate::threads::waiting(crate::threads::WaitKind::Sync, || {
            // Marked durable by its group's sync (`txn/group.rs`).
            tx.sync_commit(lsn, at)?;
            self.tx.wait_durable(at)
        })
    }

    /// `commit_publishing`'s first phase. It takes the commit timestamp,
    /// has every participant validate at it, and appends the commit record.
    /// It answers the commit under way, its record's position if it wrote
    /// one, and the time it took. A refusal keeps the timestamp taken, which
    /// ends as the commit under way goes, before the rollback's abort record
    /// names it (RULES.md D1501).
    fn commit_appended(&self, tx: &Txn, joined: &[Joined]) -> std::result::Result<Appended<'_>, Refused> {
        let mut committing = self.tx.commit_timestamp();
        let at = committing.at;
        let appended = Self::validate_participants(tx, joined, at).and_then(|()| {
            let now = self.clock.now();
            // Its record's wall time never goes back (`Clock::commit_wall`).
            tx.append_commit(at, self.tx.clock.commit_wall(now)).map(|lsn| (lsn, now))
        });
        match appended {
            Ok((lsn, now)) => {
                if lsn.is_some() {
                    committing.syncs();
                }
                Ok((committing, (lsn, now)))
            }
            Err(e) => Err((e, at)),
        }
    }

    /// Phase 1. Asks every participant in `joined` to validate at the
    /// commit timestamp `at`. Nothing has committed if this fails.
    pub(super) fn validate_participants(tx: &Txn, joined: &[Joined], at: Timestamp) -> Result<()> {
        for Joined { table, storage } in joined {
            if let Err(e) = storage.validate(tx.id, at) {
                // [DESIGN] RULES.md D441. The refusal rests on commits
                // before it, and is told once they are durable.
                if e.code == Code::Conflict {
                    tx.depend(Self::rests_on(tx, at));
                }
                // A conflict keeps its code, so the program can tell it to
                // run the transaction again (RULES.md D29).
                let code = if e.code == Code::Conflict { Code::Conflict } else { Code::CommitFailed };
                return Err(SqlError::new(
                    code,
                    format!(
                        "[X3.135-1986 §8.2] the engine of {table} refused to commit, so the transaction was rolled back: {}",
                        e.described()
                    ),
                ));
            }
        }
        Ok(())
    }

    /// The last commit a refusal of `tx` validated at `at` rests on, that
    /// before `at`. \[EXTENSION\] A branch preparing has no commit
    /// timestamp yet (`PREPARED`, `KEPT_AGAIN`), so its refusal rests on
    /// the commits taken so far, and not on one never taken (RULES.md
    /// D3776).
    fn rests_on(tx: &Txn, at: Timestamp) -> Timestamp {
        if at >= super::branches::KEPT_AGAIN { tx.origin.shared.clock.latest_commit() } else { at.saturating_sub(1) }
    }

    /// [X3.135-1986 §8.9 GR1, GR3] Cancels every change and terminates the transaction.
    ///
    /// # Errors
    ///
    /// SQLCODE -914 if a change could not be undone. The transaction still ends.
    /// SQLCODE -922 if a commit it rests on was left in doubt by a failed sync.
    pub(crate) fn rollback(&self, tx: &Txn) -> Result<()> {
        self.rollback_logged(tx, false)
    }

    /// `rollback`, which if `durable` lets its locks go only once its abort
    /// record is synced, as a branch prepared does, its prepare record in
    /// the log (RULES.md D4304).
    ///
    /// # Errors
    ///
    /// As `rollback`'s. If `durable`, SQLCODE -922 if its abort record was
    /// not appended or not synced. Its changes are undone, its locks still
    /// held and the database takes no change until it is opened again.
    pub(crate) fn rollback_logged(&self, tx: &Txn, durable: bool) -> Result<()> {
        // Never refused by the memory budget, nor the collection after,
        // which gives back what the undo leaves (RULES.md D38).
        let _undoing = Undoing::begin();
        // Undo first, then release the locks. A damaged table is marked before
        // its locks are released, so no other transaction sees it partly undone.
        let (failures, joined) = tx.undo_whole()?;
        let damage = self.report_damage(&failures, "the transaction's rollback");
        if durable {
            self.abort_durable(tx)?;
        }
        tx.release();
        self.collect_ended(tx, &joined);
        // [DESIGN] RULES.md D850. A completion told only as the
        // transaction ends waits as it would have, though it rolled back.
        tx.replied(damage)
    }
}

impl Txn {
    /// What a rollback does under the gate, by the transaction alone. So one
    /// dropped without its end is rolled back as one a session rolls back
    /// (`release.rs`, RULES.md D1259). Its changes are undone, each engine
    /// it joined is told, the records it holds are dropped, and its abort
    /// record is written (`log_abort`). It returns the changes that could
    /// not be undone, and the participants. Its locks are still held.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if its state's lock is poisoned. Nothing is undone then.
    pub(super) fn undo_whole(&self) -> Result<(Vec<UndoFailure>, Vec<Joined>)> {
        let _gate = self.origin.shared.gate.enter();
        let (undo, joined) = {
            let mut st = self.state()?;
            (st.undo.take_from(0), mem::take(&mut st.joined))
        };
        // A run of entries that cannot be read back fails the tables it may
        // have changed. The rest are undone all the same.
        let mut failures = match undo {
            Ok(undo) => undo.apply(self.id),
            Err(error) => vec![UndoFailure { table: None, error, rows: true }],
        };
        for Joined { table, storage } in &joined {
            if let Err(error) = storage.rollback(self.id) {
                failures.push(UndoFailure { table: Some(QualifiedName::clone(table)), error, rows: true });
            }
        }
        self.log_abort();
        Ok((failures, joined))
    }
}

impl Transactions {
    /// Notes that `table`'s engine has maintenance due, for the
    /// database's maintenance thread (`db/maintenance.rs`).
    pub(crate) fn note_maintenance(&self, table: &QualifiedName) {
        let mut noted = lock_builtin(&self.maintenance);
        // Asked first, so a table noted already is not copied again.
        if !noted.contains(table) {
            noted.insert(table.clone());
        }
        self.noted.store(true, Ordering::Release);
    }

    /// Whether a table has maintenance due, looked at without a lock, as
    /// every transaction's end looks.
    pub(crate) fn maintenance_due(&self) -> bool {
        self.noted.load(Ordering::Acquire)
    }

    /// \[DESIGN\] RULES.md D2810. Whether the maintenance job is to be
    /// asked for. It is if a table is noted and the job has not been asked
    /// for since it last took the tables noted, nor looks again itself. It
    /// counts as asked from now. So the ends of a busy table's transactions
    /// ask for the job once a round, not each.
    pub(crate) fn ask_maintenance(&self) -> bool {
        self.noted.load(Ordering::Acquire)
            && !self.maintenance_asked.load(Ordering::Acquire)
            && !self.maintenance_asked.swap(true, Ordering::AcqRel)
    }

    /// \[DESIGN\] RULES.md D2810. The maintenance job looks again itself
    /// at the tables it noted again, as none could do work now, so no end
    /// asks for it sooner.
    pub(crate) fn maintenance_looks_again(&self) {
        self.maintenance_asked.store(true, Ordering::Release);
    }

    /// The tables noted with maintenance due, forgotten. The job is to be
    /// asked for again for any noted from now.
    pub(crate) fn take_maintenance(&self) -> BTreeSet<QualifiedName> {
        let mut noted = lock_builtin(&self.maintenance);
        self.noted.store(false, Ordering::Release);
        self.maintenance_asked.store(false, Ordering::Release);
        mem::take(&mut *noted)
    }

    /// Notes that `table`, of an assertion's kept totals, has rows to fold,
    /// for the database's job folding them (`db/assertions/fold.rs`).
    pub(crate) fn note_fold(&self, table: &QualifiedName) {
        lock_builtin(&self.folds).insert(table.clone());
    }

    /// Whether a table of kept totals has rows to fold.
    pub(crate) fn folds_due(&self) -> bool {
        !lock_builtin(&self.folds).is_empty()
    }

    /// The tables noted with rows to fold, forgotten.
    pub(crate) fn take_folds(&self) -> BTreeSet<QualifiedName> {
        mem::take(&mut *lock_builtin(&self.folds))
    }
}
