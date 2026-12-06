//! Validation of a transaction in a table (RULES.md D29, D38). It is the
//! two-sided check of its reads and writes against those validated before
//! and after it. Its commit is in `stamps.rs`. See `mvcc.rs`.

use std::mem;
use std::sync::atomic::Ordering;

use super::lists::decode_change;
use super::reads::{EVERY_COLUMN, changed_columns};
use super::{Images, Maker, Reads, Validated, Version};
use crate::engine::rows::undo::Held;
use crate::engine::rows::{RowTable, key};
use crate::error::{Code, Result, SqlError};
use crate::hash::xxhash::Xxh3Set;
use crate::storage::{Row, RowId};
use crate::sync::lock_builtin;
use crate::txn::branches::KEPT_AGAIN;
use crate::txn::{Timestamp, TxId};

impl RowTable {
    /// Two-sided validation of `tx` at `at`, as `mvcc.rs` describes. A
    /// transaction whose writes keep what every snapshot reads
    /// (`TableStorage::preserving`) is not validated, and no other is
    /// checked against it.
    ///
    /// \[EXTENSION\] At `PREPARED` it is a branch of a transaction over
    /// ranges that prepares, whose commit timestamp is not yet known
    /// (RULES.md D3776). It is checked as one committing after every other,
    /// and kept so until it commits or rolls back. Every validation meanwhile
    /// is refused if it read what the branch writes or wrote what the branch
    /// read, either way, as is a branch preparing beside it. So its validation
    /// at its commit timestamp, which comes after every other taken
    /// meanwhile, only moves it to its commit's place. At `KEPT_AGAIN` it
    /// is such a branch kept again after a crash, which no other kept again
    /// refuses, as they were ordered against each other before it.
    pub(in crate::engine::rows) fn validate_open(&self, tx: TxId, at: Timestamp) -> Result<()> {
        let mut me = {
            let open = self.open_of(tx)?;
            let mut open = lock_builtin(&open);
            if open.prepared {
                open.prepared = false;
                drop(open);
                lock_builtin(&self.versions.validated).commit_prepared(tx, at);
                self.versions.validated_due.fetch_min(at, Ordering::SeqCst);
                return Ok(());
            }
            if open.preserving {
                return Ok(());
            }
            // With no change and no read recorded here it is ordered against
            // none (RULES.md D448). So it is not kept, and the lock every
            // commit of the table takes is not taken.
            if open.changes.is_empty() && !open.reads.any() {
                return Ok(());
            }
            let wrote_many = open.changes.len() > self.versions.tracked();
            let mut writes = Xxh3Set::default();
            if !wrote_many {
                open.changes.visit(&decode_change, &mut |c| {
                    writes.extend((!c.made).then_some(c.id));
                    Ok(())
                })?;
            }
            open.prepared = at >= KEPT_AGAIN;
            let snapshot = open.reads_since.unwrap_or(open.snapshot);
            Validated { tx, snapshot, at, reads: mem::take(&mut open.reads), writes, wrote_many, images: None }
        };
        let mut validated = lock_builtin(&self.versions.validated);
        // With no reads here nor in any kept, no order is missed either way
        // (RULES.md D448). A missed order either way needs the other's
        // commit after this one's snapshot, so only those are walked.
        let others: &mut [Validated] = if me.reads.any() || validated.readers > 0 { validated.after(me.snapshot) } else { &mut [] };
        for other in others.iter_mut().filter(|v| v.tx != tx) {
            // It committed between this one's snapshot and its commit, and
            // wrote what this one read. So this one missed it.
            let missed_other = me.snapshot < other.at && other.at < at && self.wrote_any(other, (&me.reads, &me.writes))?;
            // It commits after this one, but read what this one writes
            // before this one committed. So it missed this one.
            let missed_me = other.snapshot < at && at < other.at && self.wrote_any(&mut me, (&other.reads, &other.writes))?;
            // [EXTENSION] RULES.md D3776. A branch prepared is ordered
            // against either way until it ends. Two kept again after a
            // crash were ordered against each other as they prepared.
            let held = other.at >= KEPT_AGAIN
                && !(at == KEPT_AGAIN && other.at == KEPT_AGAIN)
                && (self.wrote_any(other, (&me.reads, &me.writes))? || self.wrote_any(&mut me, (&other.reads, &other.writes))?);
            if missed_other || missed_me || held {
                return Err(SqlError::new(
                    Code::Conflict,
                    "[DESIGN] the transaction read rows another transaction changed meanwhile, or changed rows another read: it is not serializable; run it again",
                ));
            }
        }
        // Written only when it moves back (RULES.md D795).
        if at < self.versions.validated_due.load(Ordering::SeqCst) {
            self.versions.validated_due.fetch_min(at, Ordering::SeqCst);
        }
        validated.push(me);
        Ok(())
    }

    /// Whether `reads` consumed a column of a row `v` wrote that its change
    /// changed, read by id or with the whole table, or a condition or
    /// region read matches the row's version before or after its change,
    /// though the reader never saw it (a phantom). Its images are decoded
    /// only when the columns read do not answer (RULES.md D444, D448). Its
    /// versions are still there, because the reader is open with a
    /// snapshot before its commit and so holds the horizon before it.
    ///
    /// A row the reader wrote itself, in `own`, is no read of `v`'s change
    /// (RULES.md D455). The reader held the row from its write to its
    /// commit, so `v` changed it before that write, and the write judged
    /// that change. At one snapshot the write was refused. At READ
    /// COMMITTED it was made over `v`'s version, as the reader's own
    /// end-of-statement checks read it.
    fn wrote_any(&self, v: &mut Validated, (reads, own): (&Reads, &Xxh3Set<RowId>)) -> Result<bool> {
        if v.wrote_many {
            return Ok(reads.any());
        }
        if v.writes.is_empty() || !reads.any() {
            return Ok(false);
        }
        let mut by_id = reads.rows.iter().filter(|(id, _)| v.writes.contains(id) && !own.contains(id));
        if reads.all == Some(EVERY_COLUMN) || by_id.clone().any(|(_, &columns)| columns == EVERY_COLUMN) {
            return Ok(true);
        }
        for (&id, &columns) in &mut by_id {
            let [made, before] = self.changed_by(id, (v.tx, v.at))?;
            if changed_columns(before.as_ref(), made.as_ref()) & columns != 0 {
                return Ok(true);
            }
        }
        if reads.all.is_none() && reads.conditions.is_empty() && reads.regions.is_empty() {
            return Ok(false);
        }
        let images = self.images(v)?;
        Ok(reads.all.is_some_and(|columns| columns & images.columns != 0)
            || images.rows.matched_by(&reads.conditions, images.columns, &reads.regions))
    }

    /// `v`'s images (`Images`), decoded the first time they are asked for.
    fn images<'v>(&self, v: &'v mut Validated) -> Result<&'v Images> {
        if let Some(images) = v.images.take() {
            return Ok(v.images.insert(images));
        }
        let held = self.versions.held();
        let mut images = Images::default();
        for &id in &v.writes {
            let [made, before] = self.changed_by(id, (v.tx, v.at))?;
            images.columns |= changed_columns(before.as_ref(), made.as_ref());
            for row in [made, before].into_iter().flatten() {
                images.rows.add(row, held);
            }
        }
        Ok(v.images.insert(images))
    }

    /// The rows of the version of row `id` made by transaction `tx`, open
    /// or committed at `at`, and of the version before it, unless either is
    /// a deletion or absent. A condition matching either was answered
    /// differently by the change. They are found going back from the
    /// newest. A version not found is an error, which refuses the
    /// transaction being validated.
    fn changed_by(&self, id: RowId, (tx, at): (TxId, Timestamp)) -> Result<[Option<Row>; 2]> {
        let Some(newest) = self.tree.get(&key(id))? else { return Ok([None, None]) };
        let mut bytes = Held::from(newest);
        loop {
            let version = Version::parse(&bytes)?;
            let maker = self.maker(&version);
            if maker == Maker::Open(tx) || maker == Maker::Committed(at) {
                let made = self.row_of(id, &version)?;
                let lost = |e| self.lost(e, &bytes, super::gone::Walker::Validating(tx));
                let before = self.undo.older(&version).map_err(lost)?;
                let before = before.map(|b| Version::parse(&b).and_then(|v| self.row_of(id, &v))).transpose()?.flatten();
                return Ok([made, before]);
            }
            let older = self.undo.older(&version).map_err(|e| self.lost(e, &bytes, super::gone::Walker::Validating(tx)))?;
            let Some(older) = older else {
                return Err(SqlError::new(
                    Code::Conflict,
                    format!("[DESIGN] the version row {id} had at {at} is gone; run the transaction again"),
                ));
            };
            bytes = older;
        }
    }

    /// The row `version` of row `id` holds, unless a deletion.
    fn row_of(&self, id: RowId, version: &Version<'_>) -> Result<Option<Row>> {
        if version.deleted {
            return Ok(None);
        }
        self.decode(id, version.record, None).map(Some)
    }
}

/// \[DESIGN\] The transactions validated in a table that one could still
/// be ordered against, in the order of their commits, and how many of them
/// read anything. While none did, one that read nothing is checked against
/// none (RULES.md D448). In commit order a validation walks only those
/// committed after its snapshot. A collection drops those at or before its
/// horizon from the front, however many a lagging horizon keeps.
#[derive(Default)]
pub(super) struct Certified {
    entries: Vec<Validated>,
    pub(super) readers: usize,
}

impl Certified {
    /// Adds `v` in its commit's place, after every one kept that committed
    /// at or before it. Validations may come out of commit order.
    pub(super) fn push(&mut self, v: Validated) {
        self.readers = self.readers.saturating_add(usize::from(v.reads.any()));
        let place = self.entries.partition_point(|kept| kept.at <= v.at);
        self.entries.insert(place, v);
    }

    /// \[EXTENSION\] Moves the branch `tx` prepared to its commit at `at`,
    /// if it is kept prepared (RULES.md D3776).
    pub(super) fn commit_prepared(&mut self, tx: TxId, at: Timestamp) {
        let Some(place) = self.entries.iter().rposition(|v| v.tx == tx && v.at >= KEPT_AGAIN) else { return };
        let mut v = self.entries.remove(place);
        self.readers = self.readers.saturating_sub(usize::from(v.reads.any()));
        v.at = at;
        self.push(v);
    }

    /// Those committed after `snapshot`.
    pub(super) fn after(&mut self, snapshot: Timestamp) -> &mut [Validated] {
        let from = self.entries.partition_point(|kept| kept.at <= snapshot);
        self.entries.get_mut(from..).unwrap_or_default()
    }

    /// Keeps those `keep` says.
    pub(super) fn retain(&mut self, keep: impl FnMut(&Validated) -> bool) {
        self.entries.retain(keep);
        self.readers = self.entries.iter().filter(|v| v.reads.any()).count();
    }

    /// Drops those committed at or before `horizon`. No transaction open or
    /// to come has a snapshot before them.
    pub(super) fn drop_through(&mut self, horizon: Timestamp) {
        let upto = self.entries.partition_point(|kept| kept.at <= horizon);
        let dropped = self.entries.drain(..upto).filter(|v| v.reads.any()).count();
        self.readers = self.readers.saturating_sub(dropped);
    }

    /// Whether none is kept.
    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The earliest commit of one kept.
    pub(super) fn earliest(&self) -> Option<Timestamp> {
        self.entries.first().map(|v| v.at)
    }
}
