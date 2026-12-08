//! \[EXTENSION\] The branches of transactions over ranges prepared in a
//! database (RULES.md D3776, D3777). A branch is the part of such a
//! transaction one range runs. It prepares (`State::prepare`). It is
//! validated at `PREPARED`, which keeps what it read and wrote ordered
//! against every transaction until it ends, and its records and a prepare
//! record naming it are synced. Its transaction is then kept here by its
//! name, with its locks and versions, until it is told its transaction's
//! decision, over its link or, once that is lost, by asking its anchor
//! range (`decided.rs`). It commits at a commit timestamp taken as it
//! commits, its commit record naming the transaction's global timestamp,
//! or it rolls back.
//!
//! Branches commit here in the order of their global timestamps. A branch
//! told its global timestamp waits for each other branch prepared here at
//! a hybrid time below it that is not yet decided, or is decided at a
//! global timestamp before its own and has not yet committed. A branch
//! that prepares later reads a hybrid time past every global timestamp
//! committed here (`Branches::greatest`), so it commits after them. So a
//! snapshot sees the transactions over ranges committed here as a run of
//! their global order, never one without another before it.
//!
//! The wait is for decisions and for commits ahead in that order. A
//! branch prepared waits for no lock. An anchor's commit is its
//! transaction's decision, so it waits only as `ahead.rs` allows, and else
//! its transaction rolls back (RULES.md D4297).

mod ahead;
mod decided;
mod fellows;
pub(crate) mod shown;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use super::{PREPARED, Timestamp, TxId, Txn};
use crate::catalog::QualifiedName;
use crate::db::{Publish, Staged, State};
use crate::error::{Code, Result, SqlError, SqlState};
use crate::log::Lsn;
use crate::log::record::{Change, Record};
use crate::span::PreparedBranch;
use crate::storage::{Row, RowId};
use crate::sync::lock;

/// \[EXTENSION\] The timestamp a branch prepared before a crash is
/// validated at as recovery keeps it again (RULES.md D3776). It is held
/// as one at `PREPARED` is, but no other kept again is refused for it, as
/// each read and wrote nothing the other did when they prepared. What a
/// branch kept again read is the whole of each table it joined, as its
/// reads are not logged.
pub(crate) const KEPT_AGAIN: Timestamp = PREPARED - 1;

/// One branch kept.
struct Branch {
    tx: Arc<Txn>,
    time: u64,
    global: Option<Timestamp>,
    /// Of the branch on its transaction's anchor range, the other ranges
    /// its transaction has branches on; none for another.
    ranges: Vec<u64>,
    /// Of a branch on another range, its transaction's ranges but the
    /// anchor (RULES.md D4250).
    fellows: Vec<u64>,
    /// When it was kept.
    since: Instant,
    /// The definitions it changed, published as it commits (RULES.md
    /// D3780).
    staged: Option<Staged>,
}

/// \[EXTENSION\] The decision of a transaction over ranges committed on
/// its anchor range, kept until each other range's branch learned it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Decided {
    /// Its global timestamp.
    pub(crate) global: Timestamp,
    /// The ranges whose branches have not yet learned it.
    pub(crate) awaiting: BTreeSet<u64>,
    /// When it was kept.
    pub(crate) since: Instant,
}

/// \[EXTENSION\] A branch prepared that a log read left open, to be kept
/// again once the database serves (`db/recovery/branches.rs`). Its
/// transaction, its name, hybrid time and tables joined as its prepare
/// record names them, the changes of rows it made that stand, in order,
/// and its changes of definitions as logged, in order (RULES.md D3780).
pub(crate) struct Left {
    pub(crate) tx: TxId,
    pub(crate) name: Vec<u8>,
    pub(crate) time: u64,
    pub(crate) joined: Vec<QualifiedName>,
    pub(crate) fellows: Vec<u64>,
    pub(crate) changes: Vec<Redo>,
    pub(crate) defined: Vec<Change>,
    /// The transactions of the same branch kept again before, whose
    /// prepare records stand with no end, ended once it is kept again
    /// (RULES.md D4239).
    pub(crate) superseded: Vec<TxId>,
}

/// A row change of a branch left, made again: a row inserted, a row's
/// new image, or a row deleted, each by the row's id in the log.
pub(crate) enum Redo {
    Insert(QualifiedName, RowId, Row),
    Update(QualifiedName, RowId, Row),
    Delete(QualifiedName, RowId),
}

/// \[EXTENSION\] The branches prepared in a database, by name.
#[derive(Default)]
pub(crate) struct Branches {
    held: Mutex<BTreeMap<Vec<u8>, Branch>>,
    /// The branches the last log read left open, until they are kept again.
    left: Mutex<Vec<Left>>,
    /// The names of the branches taken from `left` to keep again, until
    /// each is held, so no answer finds one neither left nor held
    /// (RULES.md D4301).
    keeping: Mutex<BTreeSet<Vec<u8>>>,
    /// Signalled as a branch is decided or ends.
    moved: Condvar,
    /// The greatest global timestamp a commit here named.
    greatest: AtomicU64,
    /// The names of the transactions this database's sessions are
    /// committing as coordinators, from before their branches prepare
    /// until each was told its decision.
    coordinating: Mutex<BTreeSet<Vec<u8>>>,
    /// The decisions of transactions anchored here, by name, until every
    /// branch learned its own (`decided.rs`).
    decided: Mutex<BTreeMap<Vec<u8>, Decided>>,
    /// The branches kept here with no link to tell them their decision,
    /// which ask their anchor ranges for it.
    unserved: Mutex<BTreeSet<Vec<u8>>>,
    /// The rounds of asking in a row that left a branch undecided, and the
    /// sequence its waits are drawn from (`decided.rs`).
    asking: Mutex<(u32, Option<crate::vector::random::Random>)>,
    /// The branches served here not yet prepared, by name
    /// (`fellows.rs`, RULES.md D4251).
    serving: Mutex<BTreeMap<Vec<u8>, fellows::Serving>>,
    /// The transactions whose branches here, or decisions kept here, ended
    /// last, newest last (`shown.rs`, RULES.md D4252).
    recent: Mutex<VecDeque<shown::Ended>>,
}

/// SQLCODE -910, for a branch not prepared here.
fn unknown(name: &[u8]) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3777: no branch named {} is prepared here", String::from_utf8_lossy(name)))
}

impl Branches {
    /// Keeps `tx`, prepared at hybrid time `time`, as the branch `name`,
    /// with the definitions it changed, `staged`, and of an anchor's
    /// branch the other ranges of its transaction.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a branch of that name is kept.
    pub(crate) fn hold(
        &self,
        name: &[u8],
        (tx, staged): (Arc<Txn>, Option<Staged>),
        (time, ranges, fellows): (u64, &[u64], Vec<u64>),
    ) -> Result<()> {
        let mut held = lock(&self.held)?;
        if held.contains_key(name) {
            return Err(SqlError::new(
                Code::Api,
                format!("[EXTENSION] RULES.md D3777: a branch named {} is prepared here already", String::from_utf8_lossy(name)),
            ));
        }
        held.insert(name.to_vec(), Branch { tx, time, global: None, ranges: ranges.to_vec(), fellows, since: Instant::now(), staged });
        Ok(())
    }

    /// The branch `name`, told to commit at global timestamp `global`, once
    /// each branch before it in the global order has committed, as the
    /// module's documentation says, whether it is an anchor's, and the
    /// definitions it changed. Unless it `waits`, it waits for none, and
    /// a branch told so before is told again.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if no branch of that name is kept, or it was told to
    /// commit already. SQLCODE -917 if it does not wait and a branch is
    /// before it, the branch then left told its global timestamp, to be
    /// told again (RULES.md D4303).
    pub(crate) fn deciding(&self, name: &[u8], (global, waits): (Timestamp, bool)) -> Result<(Arc<Txn>, bool, Option<Staged>)> {
        let mut held = lock(&self.held)?;
        let branch = held.get_mut(name).ok_or_else(|| unknown(name))?;
        if branch.global.is_some_and(|told| waits || told != global) {
            return Err(SqlError::new(Code::Api, "[EXTENSION] RULES.md D3777: the branch was told to commit already"));
        }
        branch.global = Some(global);
        let (tx, anchor, staged) = (Arc::clone(&branch.tx), !branch.ranges.is_empty(), branch.staged.take());
        self.moved.notify_all();
        loop {
            let before = ahead::ahead(&held, name, global);
            if before.is_empty() {
                return Ok((tx, anchor, staged));
            }
            // An anchor not yet decided rolls back rather than wait as it
            // may not (RULES.md D4297).
            if let Some(e) = anchor.then(|| ahead::refused(tx.lock_wait, name, &before)).flatten() {
                if let Some(undone) = held.get_mut(name) {
                    (undone.global, undone.staged) = (None, staged);
                }
                self.moved.notify_all();
                return Err(e);
            }
            // The job asking outcomes may be what would end a branch before
            // it, so it waits for none. The branch keeps its global
            // timestamp, so one after it in the global order goes on.
            if !waits {
                if let Some(left) = held.get_mut(name) {
                    left.staged = staged;
                }
                self.moved.notify_all();
                return Err(SqlError::new(
                    Code::TransactionState,
                    "[EXTENSION] RULES.md D4303: a branch before it in the global order has not committed, so it is left for the next round",
                ));
            }
            held = self.moved.wait(held).map_err(crate::sync::poisoned)?;
        }
    }

    /// The branch `name`, to roll back, and the definitions it changed.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if no branch of that name is kept, or it was told to
    /// commit.
    pub(crate) fn abandoning(&self, name: &[u8]) -> Result<(Arc<Txn>, Option<Staged>)> {
        let mut held = lock(&self.held)?;
        let branch = held.get_mut(name).ok_or_else(|| unknown(name))?;
        if branch.global.is_some() {
            return Err(SqlError::new(Code::Api, "[EXTENSION] RULES.md D3777: the branch was told to commit, so it does not roll back"));
        }
        Ok((Arc::clone(&branch.tx), branch.staged.take()))
    }

    /// Forgets the branch `name`, which ended, committed at global
    /// timestamp `global` or rolled back with none. An anchor's branch
    /// committed leaves its decision kept, taken before the branch is let
    /// go, so an outcome asked never finds neither.
    pub(crate) fn ended(&self, name: &[u8], global: Option<Timestamp>) {
        if let Some(global) = global {
            self.saw(global);
        }
        if let Ok(mut held) = lock(&self.held) {
            if let (Some(global), Some(branch)) = (global, held.get(name))
                && !branch.ranges.is_empty()
            {
                self.decide(name, global, &branch.ranges);
            }
            // Noted before it is let go, so a fellow asking finds one or
            // the other (`fellows.rs`).
            if let Some(branch) = held.get(name) {
                self.ended_last(name, branch, global);
            }
            held.remove(name);
        }
        if let Ok(mut unserved) = lock(&self.unserved) {
            unserved.remove(name);
        }
        self.moved.notify_all();
    }

    /// Notes a global timestamp a commit here named, as recovery reads one.
    pub(crate) fn saw(&self, global: Timestamp) {
        self.greatest.fetch_max(global, Ordering::AcqRel);
    }

    /// The greatest global timestamp a commit here named, 0 for none. A
    /// range's hybrid clock reads past it before a branch prepares.
    pub(crate) fn greatest(&self) -> Timestamp {
        self.greatest.load(Ordering::Acquire)
    }

    /// Notes `left`, the branches a log read left open, in place of any
    /// noted before.
    pub(crate) fn leave(&self, left: Vec<Left>) {
        if let Ok(mut held) = lock(&self.left) {
            *held = left;
        }
    }

    /// The branches noted left open, which are forgotten here, each noted
    /// as being kept again until `kept_again` says it is held.
    pub(crate) fn take_left(&self) -> Vec<Left> {
        let mut keeping = lock(&self.keeping);
        let left = lock(&self.left).map(|mut left| std::mem::take(&mut *left)).unwrap_or_default();
        if let Ok(keeping) = keeping.as_mut() {
            keeping.extend(left.iter().map(|b| b.name.clone()));
        }
        left
    }

    /// Notes the branch `name`, taken from those left open, held again.
    pub(crate) fn kept_again(&self, name: &[u8]) {
        if let Ok(mut keeping) = lock(&self.keeping) {
            keeping.remove(name);
        }
    }

    /// \[EXTENSION\] Whether the branch `name` was left open by the last
    /// log read and is not yet held again, so no answer reads its absence
    /// from the branches held as its end (RULES.md D4301).
    pub(crate) fn pending_again(&self, name: &[u8]) -> bool {
        let left = lock(&self.left).map_or(true, |left| left.iter().any(|b| b.name == name));
        left || lock(&self.keeping).map_or(true, |keeping| keeping.contains(name))
    }

    /// The branches kept, in the order of their names.
    pub(crate) fn listed(&self) -> Vec<PreparedBranch> {
        lock(&self.held).map_or_else(
            |_| Vec::new(),
            |held| held.iter().map(|(name, b)| PreparedBranch { name: name.clone(), time: b.time, global: b.global }).collect(),
        )
    }
}

impl Txn {
    /// Sets the global timestamp its commit record names (RULES.md D3777).
    pub(crate) fn set_global(&self, global: Timestamp) -> Result<()> {
        self.state()?.global = global;
        Ok(())
    }

    /// The global timestamp its commit record names, 0 for a transaction
    /// on one range.
    pub(super) fn global(&self) -> Timestamp {
        self.state().map_or(0, |st| st.global)
    }

    /// Writes its records held and its prepare record, naming its branch
    /// `name`, prepared at hybrid time `time`, that joined `joined`, and of
    /// an anchor's branch the other ranges of its transaction, and syncs
    /// them, so its vote outlasts a crash. It writes none with no log.
    ///
    /// # Errors
    ///
    /// The log's, if it cannot append or sync them.
    fn append_prepared(&self, (name, time): (&[u8], u64), joined: Vec<QualifiedName>, (ranges, fellows): (&[u64], &[u64])) -> Result<()> {
        let Some(log) = self.origin.log.as_ref() else { return Ok(()) };
        let shared = &self.origin.shared;
        shared.taking_changes()?;
        let change = Change::Prepared { name: name.to_vec(), time, joined, ranges: ranges.to_vec(), fellows: fellows.to_vec() };
        let record = Record { tx: self.id, change };
        record.sized()?;
        let lsn: Lsn = self.write_with(log, &record)?;
        // Its end is logged too, as of a transaction that wrote.
        self.state()?.logged = true;
        shared.sync(&**log, lsn)
    }
}

impl State {
    /// \[EXTENSION\] Prepares `tx` as the branch `name` of a transaction
    /// over ranges, at hybrid time `time` (RULES.md D3776). `ranges` are,
    /// for the branch on the transaction's anchor range, its other ranges,
    /// and none for another branch. Every engine it joined validates it at
    /// `PREPARED`, then its records and its prepare record are synced. It
    /// is then kept with its locks and versions, its session no longer
    /// holding it, until `commit_prepared` or `rollback_prepared`. A
    /// refusal rolls it back.
    ///
    /// # Errors
    ///
    /// As `commit`'s refusals. SQLCODE -900 for a transaction that wrote a
    /// temporary table, whose rows are its session's. The log's, if the
    /// prepare record cannot be appended or synced, the branch then kept
    /// all the same, as the record may stand.
    pub(crate) fn prepare(&self, (tx, staged): (&Arc<Txn>, Option<Staged>), (name, time): (&[u8], u64), ranges: &[u64]) -> Result<()> {
        self.prepare_at((tx, staged), (name, time), (ranges, PREPARED))
    }

    /// \[EXTENSION\] Prepares `tx` as `prepare` does, as the branch `name`
    /// kept again after a crash, which no other kept again refuses
    /// (`KEPT_AGAIN`, `db/recovery/branches.rs`).
    ///
    /// # Errors
    ///
    /// As `prepare`'s.
    pub(crate) fn prepare_again(&self, (tx, staged): (&Arc<Txn>, Option<Staged>), (name, time): (&[u8], u64)) -> Result<()> {
        // Its prepare record stands in the log under the id it had, so it
        // ends with an abort record durable whatever this prepare meets.
        tx.note_reached();
        self.prepare_at((tx, staged), (name, time), (&[], KEPT_AGAIN))
    }

    /// `prepare`'s work, every engine validating `tx` at `at`. A branch
    /// refused discards the definitions it changed, `staged`.
    fn prepare_at(
        &self,
        (tx, staged): (&Arc<Txn>, Option<Staged>),
        (name, time): (&[u8], u64),
        (ranges, at): (&[u64], Timestamp),
    ) -> Result<()> {
        self.end_load(tx)?;
        let gate = self.tx.gate.enter();
        let joined = tx.state()?.joined.clone();
        let names: Vec<QualifiedName> = joined.iter().map(|j| QualifiedName::clone(&j.table)).collect();
        let temporary = names.iter().find(|t| self.catalog.table(t).is_none_or(|desc| desc.temporary.is_some()));
        // A branch a fellow's question refused never prepares (RULES.md
        // D4251).
        let validated = self.tx.branches.preparing(name).and_then(|fellows| match temporary {
            Some(t) => Err(SqlError::new(
                Code::Unsupported,
                format!("[EXTENSION] RULES.md D3776: {t} is a temporary table, whose rows a branch over ranges does not keep"),
            )),
            None => tx.check_committable().and_then(|()| Self::validate_participants(tx, &joined, at)).map(|()| fellows),
        });
        let fellows = match validated {
            Ok(fellows) => fellows,
            Err(e) => {
                drop(gate);
                self.tx.branches.not_prepared(name);
                staged.iter().for_each(Staged::discard);
                self.rollback(tx)?;
                return Err(if e.code == Code::Conflict { e.with_state(SqlState::SERIALIZATION_FAILURE) } else { e });
            }
        };
        let appended = tx.append_prepared((name, time), names, (ranges, &fellows));
        // [EXTENSION] RULES.md D3789. Kept before the gate is left, so one
        // who shuts it finds listed each branch whose prepare is written,
        // as a hand-off reading the log on needs (`handing/moved.rs`).
        let held = self.tx.branches.hold(name, (Arc::clone(tx), staged), (time, ranges, fellows));
        drop(gate);
        self.tx.branches.prepared_now(name);
        held?;
        appended
    }

    /// \[EXTENSION\] Commits the branch `name` at global timestamp `global`,
    /// once each branch before it in the global order has (RULES.md D3777).
    /// It commits as `commit` does, at a commit timestamp taken now, its
    /// commit record naming `global`. A branch that wrote nothing changed
    /// nothing, and ends as one rolled back does, but the anchor's, whose
    /// commit record is its transaction's decision. The definitions it
    /// changed are published by `publish` with its commit timestamp, as a
    /// transaction's are as it commits (RULES.md D3780). It returns the
    /// branch's transaction, how its commit ended, which the caller holds
    /// in doubt if its record's sync failed (RULES.md D25), and whether its
    /// commit record was appended (RULES.md D4235).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if no branch of that name is prepared, or it was told
    /// to commit already.
    pub(crate) fn commit_prepared(
        &self,
        (name, global, waits): (&[u8], Timestamp, bool),
        publish: &mut Publish<'_>,
    ) -> Result<(Arc<Txn>, Result<()>, bool)> {
        let (tx, anchor, staged) = match self.tx.branches.deciding(name, (global, waits)) {
            Ok(deciding) => deciding,
            // An anchor refused its wait is not decided, so it rolls back
            // (RULES.md D4297).
            Err(e) if e.code == Code::Conflict => {
                drop(self.rollback_prepared(name));
                return Err(e);
            }
            Err(e) => return Err(e),
        };
        // A branch that logged nothing, prepared with no log, has no
        // record to write. One that logged its prepare record ends with a
        // commit record though it wrote no row, as an anchor's does, so
        // the log read after holds its end (RULES.md D4238, D4302).
        let mut recorded = !(tx.wrote() || tx.logged() || anchor);
        let ended = tx.set_global(global).and_then(|()| match &staged {
            _ if recorded => self.rollback(&tx),
            Some(defined) => self.commit_recording(&tx, &mut |at| publish(defined, at), (&mut recorded, !anchor, true)),
            None => self.commit_recording(&tx, &mut |_| Ok(()), (&mut recorded, !anchor, true)),
        });
        // A commit refused before its record was written rolled back, so an
        // anchor keeps no decision of it, and its transaction is presumed
        // aborted (RULES.md D4235). One whose record the log took but whose
        // sync failed may stand or not. It stays held, so the anchor answers
        // undecided until the database, taking no change, is opened again
        // and its recovery reads the log (RULES.md D25).
        // [EXTENSION] RULES.md D4310. A branch whose own commit record was
        // refused is in doubt too, as the anchor may have committed, so it
        // is neither ended nor shown or told to a fellow rolled back. So is
        // an anchor's whose abort record is not durable (RULES.md D4304).
        let in_doubt = (recorded || !anchor || ended.as_ref().is_err_and(|e| e.code == Code::InDoubt))
            && ended.is_err()
            && self.tx.stopped_by().is_some();
        if !in_doubt {
            self.tx.branches.ended(name, recorded.then_some(global));
        }
        // A branch prepared here whose commit record was refused stays
        // prepared, the database taking no change until it is opened again
        // and its recovery keeps the branch to ask the anchor (RULES.md
        // D4236, D3776). It is held in doubt meanwhile.
        let ended = match ended {
            Err(e) if !recorded && !anchor => {
                Err(SqlError::new(
                    Code::InDoubt,
                    format!(
                        "[EXTENSION] RULES.md D4236: the commit record of a branch prepared here could not be written, so it ends once the database is opened again and its recovery asks the anchor: {}",
                        e.described()
                    ),
                )
                .with_state(SqlState::TRANSACTION_RESOLUTION_UNKNOWN))
            }
            ended => ended,
        };
        Ok((tx, ended, recorded))
    }

    /// \[EXTENSION\] Rolls back the branch `name` (RULES.md D3777).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if no branch of that name is prepared, or it was told
    /// to commit. As `rollback`'s.
    pub(crate) fn rollback_prepared(&self, name: &[u8]) -> Result<()> {
        let (tx, staged) = self.tx.branches.abandoning(name)?;
        // Its definitions are let go though it may stay prepared below, as
        // its transaction rolls back and an opening makes them again from
        // the log.
        staged.iter().for_each(Staged::discard);
        // [EXTENSION] RULES.md D4304. Its locks go and it ends only once its
        // abort record is durable after its prepare record. Else it stays
        // prepared, so no other transaction prepares over what it holds
        // while the log still holds it prepared.
        let ended = self.rollback_logged(&tx, true);
        if !ended.as_ref().err().is_some_and(|e| e.code == Code::InDoubt) {
            self.tx.branches.ended(name, None);
        }
        ended
    }
}
