//! The first pass of recovery, analysis (RULES.md D25). It finds which
//! transactions committed and where, which rolled back, and which ranges
//! of their changes undone statements canceled. It keeps each commit's
//! timestamp and floor, and the timestamps abort records name, for a
//! following database's replay and covered timestamp (RULES.md D1502).

use std::collections::{HashMap, HashSet};

use super::changes::RowChange;
use crate::log::Lsn;
use crate::log::record::{Change, Record};
use crate::txn::{Ended, Timestamp, TxId};

/// What analysis found.
#[derive(Default)]
pub(super) struct Analysis {
    /// Each transaction committed, and where its commit record is.
    pub(super) committed: HashMap<TxId, Lsn>,
    /// Each transaction rolled back, and where its abort record is.
    pub(super) rolled_back: HashMap<TxId, Lsn>,
    /// For each transaction, the ranges of positions its undone statements
    /// canceled. Each runs from the statement's first change to its undo
    /// record.
    pub(super) cancelled: HashMap<TxId, Vec<(Lsn, Lsn)>>,
    /// Each transaction that changed a row or a large object, or ended.
    pub(super) transactions: HashSet<TxId>,
    /// The highest transaction id read, and apart from it the highest
    /// commit timestamp a commit or abort record names (RULES.md D1644).
    pub(super) highest: (TxId, Timestamp),
    /// The latest wall time of a commit read (RULES.md D164).
    pub(super) wall: i64,
    /// Each transaction committed, with its commit timestamp and its
    /// record's floor.
    stamps: HashMap<TxId, (Timestamp, Timestamp)>,
    /// The commit timestamps abort records name.
    abandoned: Vec<Timestamp>,
    /// Where the image the tables were reopened by was captured, the
    /// position before which the tables and indexes hold every change and
    /// at which they hold none, if they were reopened by one.
    pub(super) captured: Option<Lsn>,
    /// Where the newest checkpoint record read is. A checkpoint captures
    /// at or before its record, so files made durable by a checkpoint
    /// whose image was not recorded hold no change after it.
    pub(super) checkpointed: Option<Lsn>,
    /// \[EXTENSION\] The greatest global timestamp a commit names (RULES.md
    /// D3777).
    pub(super) global: Timestamp,
    /// \[EXTENSION\] Each branch prepared, by its transaction, with its
    /// prepare record's position and change (RULES.md D3776).
    prepared: HashMap<TxId, (Lsn, Change)>,
}

impl Analysis {
    /// One with nothing read yet, of tables reopened by an image captured
    /// at `captured`, if any.
    pub(super) fn captured_at(captured: Option<Lsn>) -> Analysis {
        Analysis { captured, ..Analysis::default() }
    }

    /// Whether recovery redoes or undoes every change of transaction `tx`
    /// to a table whose pages hold every change logged before `durable`. It
    /// does if it read the changes, and the transaction did not commit or
    /// committed at or after `durable` (RULES.md D533).
    pub(super) fn redoes(&self, tx: TxId, durable: Lsn) -> bool {
        self.transactions.contains(&tx) && self.committed.get(&tx).is_none_or(|&at| at >= durable)
    }

    /// Notes the record `record`, logged at `lsn`.
    pub(super) fn note(&mut self, lsn: Lsn, record: &Record) {
        self.highest.0 = self.highest.0.max(record.tx);
        match &record.change {
            Change::Commit { at, wall, floor, global } => self.note_commit((record.tx, lsn), (*at, *wall, *floor, *global)),
            Change::Checkpoint => self.checkpointed = Some(lsn),
            prepared @ Change::Prepared { .. } => {
                self.prepared.insert(record.tx, (lsn, prepared.clone()));
            }
            Change::StatementUndone { from } => self.cancelled.entry(record.tx).or_default().push((*from, lsn)),
            // A transaction counts once it changed a row or ended. One that
            // only defined an index does neither.
            Change::Abort { at } => self.note_abort(record.tx, *at, lsn),
            Change::Insert { .. }
            | Change::InsertRows { .. }
            | Change::GroupLoaded(_)
            | Change::Update { .. }
            | Change::Delete { .. }
            | Change::LobPut { .. } => {
                self.transactions.insert(record.tx);
            }
            Change::Schema { .. }
            | Change::CreateIndex { .. }
            | Change::DropIndex { .. }
            | Change::AlterIndex { .. }
            | Change::Drop { .. }
            | Change::AlterTable { .. }
            | Change::Defined { .. }
            | Change::Spatial(_)
            | Change::Setting { .. }
            | Change::User { .. }
            | Change::Owner { .. }
            | Change::RoleCreator { .. }
            | Change::UserLimits { .. }
            | Change::UserRole { .. }
            | Change::UserSignIn { .. }
            | Change::UserProtected { .. }
            | Change::UserStatementLog { .. }
            | Change::StatementLogged(_)
            | Change::Reconfiguration { .. }
            | Change::Sequence { .. }
            | Change::RestorePoint { .. }
            | Change::Forgotten { .. }
            | Change::RangeRestored { .. }
            | Change::Stale { .. }
            | Change::LobStale { .. }
            | Change::Trained { .. }
            | Change::Linked { .. }
            | Change::Ranged(_) => {}
        }
    }

    /// Notes the commit of transaction `tx`, logged at `lsn`, at `at`, by
    /// the wall clock at `wall`, under the floor `floor` and the global
    /// timestamp `global`.
    fn note_commit(&mut self, (tx, lsn): (TxId, Lsn), (at, wall, floor, global): (Timestamp, i64, Timestamp, Timestamp)) {
        self.global = self.global.max(global);
        self.highest.1 = self.highest.1.max(at);
        self.wall = self.wall.max(wall);
        self.committed.insert(tx, lsn);
        self.stamps.insert(tx, (at, floor));
        self.transactions.insert(tx);
    }

    /// Notes the abort of transaction `tx`, logged at `lsn`, which took the
    /// commit timestamp `at`, 0 if it took none.
    fn note_abort(&mut self, tx: TxId, at: Timestamp, lsn: Lsn) {
        if at != 0 {
            self.abandoned.push(at);
        }
        // A timestamp taken and not used is given never again.
        self.highest.1 = self.highest.1.max(at);
        self.rolled_back.insert(tx, lsn);
        self.transactions.insert(tx);
    }

    /// \[EXTENSION\] The branches prepared and not ended, each with its
    /// transaction, its prepare record's position and change, in the order
    /// of their records (RULES.md D3776).
    pub(super) fn open_branches(&self) -> Vec<(TxId, Lsn, Change)> {
        let mut open: Vec<(TxId, Lsn, Change)> = self
            .prepared
            .iter()
            .filter(|(tx, _)| !self.committed.contains_key(tx) && !self.rolled_back.contains_key(tx))
            .map(|(tx, (lsn, change))| (*tx, *lsn, change.clone()))
            .collect();
        open.sort_by_key(|(_, lsn, _)| *lsn);
        open
    }

    /// Whether `change`, of a branch prepared and not ended, is kept again
    /// with it: no undone statement canceled it (RULES.md D3776).
    pub(super) fn kept_again(&self, change: &RowChange) -> bool {
        self.cancelled_at(change).is_none()
    }

    /// The commit timestamp of transaction `tx`, if it committed.
    pub(super) fn committed_at(&self, tx: TxId) -> Option<Timestamp> {
        self.stamps.get(&tx).map(|&(at, _)| at)
    }

    /// The ends read that a following database's covered timestamp moves
    /// over (`txn/followed/covered.rs`).
    pub(super) fn ends(&self) -> impl Iterator<Item = Ended> + '_ {
        let committed = self
            .committed
            .iter()
            .filter_map(|(tx, &position)| self.stamps.get(tx).map(|&(at, floor)| Ended::Committed { at, floor, position }));
        committed.chain(self.abandoned.iter().map(|&at| Ended::Abandoned(at)))
    }

    /// Where the undone statement that canceled `change` was undone, if
    /// one did.
    fn cancelled_at(&self, change: &RowChange) -> Option<Lsn> {
        let ranges = self.cancelled.get(&change.tx)?;
        ranges.iter().find(|&&(from, to)| from <= change.lsn && change.lsn < to).map(|&(_, to)| to)
    }

    /// Whether `change` stands. It does if its transaction committed and no
    /// undone statement canceled it.
    pub(super) fn stands(&self, change: &RowChange) -> bool {
        self.committed.contains_key(&change.tx) && self.cancelled_at(change).is_none()
    }

    /// Whether the indexes reopened may hold an entry the change logged at
    /// `lsn` made (RULES.md D1497). They may if it was logged before their
    /// capture, or at or before the newest checkpoint record, as a capture
    /// made durable after the image was recorded is before its record. With
    /// no capture known, every change may.
    pub(super) fn may_hold(&self, lsn: Lsn) -> bool {
        self.captured.is_none_or(|at| lsn < at || self.checkpointed.is_some_and(|newest| lsn <= newest))
    }

    /// Where a change that does not stand was undone as the database ran.
    /// That is its statement's undo record, or its transaction's abort
    /// record. `None` if a crash interrupted it.
    pub(super) fn undone_at(&self, change: &RowChange) -> Option<Lsn> {
        self.cancelled_at(change).or_else(|| self.rolled_back.get(&change.tx).copied())
    }
}
