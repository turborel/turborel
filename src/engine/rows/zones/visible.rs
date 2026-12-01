//! \[DESIGN\] Whether every reader sees a zone's rows alone, for
//! index-only scans (RULES.md D34). This file holds the flags readers look
//! at, and how a sum up settles them.
//!
//! A zone is settled visible only once the index entries of the versions
//! its rows' commits superseded are taken back. A scan copies its index's
//! entries a leaf at a time (`engine/tree/scan.rs`) and asks of each as it
//! takes it, so it may hold the copy of an entry taken back since, and
//! find its zone settled visible meanwhile. Its row would then be made of
//! a key no version it sees has. So each settling is counted, and the
//! flag holds the count as it was settled. A scan takes the count before
//! it reads an index (`Zones::mark`), and a zone settled after that is not
//! visible to it, so it reads the rows of that zone.

use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use std::ops::Bound;

use super::super::version::{Maker, Version};
use super::super::{RowTable, key};
use super::{Slot, ZONE_ROWS, Zone, Zones, joined, past, zone_at};
use crate::engine::tree::Direction;
use crate::error::Result;
use crate::storage::RowId;
use crate::sync::lock_builtin;
use crate::txn::Timestamp;

/// What a zone's rows show of whether every reader sees them alone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Seen {
    /// Each newest version committed at or before the horizon, none a
    /// deletion.
    #[default]
    Visible,
    /// One not committed, or committed after the horizon, so the zone is
    /// looked at again.
    Recent,
    /// One a deletion, until collection takes it out or a write changes the
    /// zone.
    Deleted,
}

impl Seen {
    /// What a zone of rows showing `self` and a row showing `other` shows.
    pub(super) fn and(self, other: Seen) -> Seen {
        match (self, other) {
            (Seen::Recent, _) | (_, Seen::Recent) => Seen::Recent,
            (Seen::Deleted, _) | (_, Seen::Deleted) => Seen::Deleted,
            (Seen::Visible, Seen::Visible) => Seen::Visible,
        }
    }
}

/// Takes one from `count`, unless it is none, and answers what it was.
fn take_one(count: &AtomicU64) -> Option<u64> {
    let mut now = count.load(AtomicOrdering::Acquire);
    loop {
        let less = now.checked_sub(1)?;
        match count.compare_exchange_weak(now, less, AtomicOrdering::AcqRel, AtomicOrdering::Acquire) {
            Ok(_) => return Some(now),
            Err(seen) => now = seen,
        }
    }
}

impl Zones {
    /// Whether every row of the zone of row `id` is visible to every reader
    /// now, whenever it was settled so.
    #[cfg(test)]
    pub(in crate::engine::rows) fn visible(&self, id: RowId) -> bool {
        self.visible_since(id, u64::MAX)
    }

    /// Whether every row of the zone of row `id` is visible to every reader,
    /// settled so by `mark`, a count of settlings a scan took before it read
    /// the row's entry (see the module's documentation).
    pub(in crate::engine::rows) fn visible_since(&self, id: RowId, mark: u64) -> bool {
        // A cold table asked is not visible, and keeps zones from now on.
        self.warm();
        self.slot(zone_at(id)).is_some_and(|slot| {
            let settled = slot.visible.load(AtomicOrdering::Acquire);
            settled != 0 && settled <= mark
        })
    }

    /// The count of settlings so far, which a scan takes before it reads
    /// an index (see the module's documentation).
    pub(in crate::engine::rows) fn mark(&self) -> u64 {
        self.settles.load(AtomicOrdering::Acquire)
    }

    /// The rows of the zones whose rows every reader sees alone, summed,
    /// and the ranges of row ids of the others and past the last zone, in
    /// order, as `ranges` gives them (`RowTable::count_of`). Each zone's
    /// flag and rows are read together under its lock, which a write takes
    /// to clear the flag and a sum up to set both, so a zone counted holds
    /// exactly the rows its flag was set for. Its rows are then every
    /// reader's, as a write the reader sees would have cleared it.
    pub(in crate::engine::rows) fn settled(&self) -> (u64, Vec<(RowId, Option<RowId>)>) {
        self.warm();
        self.read_all();
        let mut ranges = Vec::new();
        let mut rows = 0_u64;
        let zones = self.slots.len();
        for (at, slot) in self.slots.first(zones).enumerate() {
            let zone = lock_builtin(&slot.zone);
            if slot.visible.load(AtomicOrdering::Acquire) != 0 {
                rows = rows.saturating_add(u64::from(zone.rows));
            } else {
                joined(&mut ranges, at);
            }
        }
        past(&mut ranges, zones);
        (rows, ranges)
    }

    /// Notes a version of row `id` superseded by a commit, to be collected
    /// if `added`, else collected with its index entries. The zone is
    /// unsettled again once none is left.
    pub(in crate::engine::rows) fn superseded(&self, id: RowId, added: bool) {
        if added {
            self.supersede(id);
            return;
        }
        // Taken from its zone's count if that has one, else from those
        // counted while the table was cold (`zones/cold.rs`).
        let pending = self.slot(zone_at(id)).map(|slot| &slot.pending);
        let taken = pending.and_then(take_one);
        match taken {
            Some(1) => self.unsettle(id),
            Some(_) => {}
            None => self.owed.fetch_sub(1, AtomicOrdering::SeqCst),
        }
    }

    /// Counts a version of row `id` superseded, for the table while it is
    /// cold, else for its zone.
    fn supersede(&self, id: RowId) {
        if self.owe() {
            return;
        }
        let at = zone_at(id);
        if self.slot(at).is_none() {
            self.grow_to(at);
        }
        if let Some(slot) = self.slot(at) {
            slot.pending.fetch_add(1, AtomicOrdering::AcqRel);
        }
    }

    /// Marks the zone of row `id` unsettled, to be settled again.
    pub(in crate::engine::rows) fn unsettle(&self, id: RowId) {
        let at = zone_at(id);
        let Some(slot) = self.slot(at) else { return };
        let mut zone = lock_builtin(&slot.zone);
        if !zone.unsettled {
            zone.unsettled = true;
            self.unsettled.fetch_add(1, AtomicOrdering::AcqRel);
        }
    }
}

impl RowTable {
    /// Settles `zone`, the zone of `slot`, under its lock, its rows showing
    /// `seen`. It is visible if they are and none of their superseded
    /// versions is left to collect. It is left unsettled of a commit too
    /// recent. Else it is not visible, until collection or a write
    /// unsettles it. It answers whether it settled.
    pub(super) fn settle(&self, slot: &Slot, zone: &mut Zone, seen: Seen) -> bool {
        // It is not settled either while versions superseded before the
        // table was warm are left, which no zone counts (`zones/cold.rs`).
        if seen == Seen::Recent || self.zones.owing() {
            return false;
        }
        let collected = slot.pending.load(AtomicOrdering::Acquire) == 0;
        // Counted before the flag is set, so a scan whose mark is older
        // finds the flag past it (see the module's documentation).
        let settles = &self.zones.settles;
        let settled = if seen == Seen::Visible && collected { settles.fetch_add(1, AtomicOrdering::AcqRel).saturating_add(1) } else { 0 };
        slot.visible.store(settled, AtomicOrdering::Release);
        zone.unsettled = false;
        self.zones.unsettled.fetch_sub(1, AtomicOrdering::AcqRel);
        true
    }

    /// What the newest versions of the rows of zone `at`, not stale, show
    /// of their visibility to a reader at or after `horizon`, and how many
    /// are no deletion. A zone settled so keeps its bounds, decodes no row
    /// and reads no older version.
    pub(super) fn settled_of(&self, at: usize, horizon: Timestamp) -> Result<(Seen, u32)> {
        let first = u64::try_from(at).unwrap_or(u64::MAX).saturating_mul(ZONE_ROWS);
        let (low, high) = (key(first), key(first.saturating_add(ZONE_ROWS)));
        let (mut seen, mut rows) = (Seen::Visible, 0_u32);
        for entry in self.tree.scan(Bound::Included(&low[..]), Bound::Excluded(&high[..]), Direction::Forward) {
            let (_, newest) = entry?;
            seen = seen.and(self.seen_of(&newest, horizon)?);
            rows = rows.saturating_add(u32::from(!Version::parse(&newest)?.deleted));
        }
        Ok((seen, rows))
    }

    /// What the newest version of a row, `newest`, shows of its
    /// visibility to a reader at or after `horizon` (`Seen`).
    pub(super) fn seen_of(&self, newest: &[u8], horizon: Timestamp) -> Result<Seen> {
        let version = Version::parse(newest)?;
        Ok(match self.maker(&version) {
            Maker::Open(_) => Seen::Recent,
            Maker::Committed(stamp) => {
                if stamp > horizon {
                    Seen::Recent
                } else if version.deleted {
                    Seen::Deleted
                } else {
                    Seen::Visible
                }
            }
        })
    }
}
