//! \[DESIGN\] A table's saved zones are read a segment at a time, as a
//! zone of the segment is first asked for (RULES.md D1496). Reading every
//! segment as the table opens would read a page for each 64 zones, so a
//! database would take longer to open the more rows it holds.
//!
//! A table opened reads the directory of its segments alone. Each zone of
//! its rows' ids then holds a stand-in, a zone not known, counted stale and
//! unsettled, as a zone no segment holds is. A stand-in passes every test
//! of a scan and is never visible, so a reader that came to one would be
//! right, only slower. None does, because each call that comes to a zone
//! reads its segment first. A write, a read asking whether a row is
//! visible to every reader, and the maintenance job's look at a zone read
//! the segment of that zone. A scan told conditions and a count read
//! every segment, the planner's sample those of the zones it looks at.
//! Nothing reads a zone before the first ask but a write, so a start
//! reads no segment (RULES.md D1212).
//!
//! A segment is read under the lock of its zones' place, which a call that
//! comes to it meanwhile waits for, and it puts each zone in place under
//! that zone's lock. Since each change of a zone reads its segment first,
//! a zone read is a stand-in no call has changed. A segment that cannot be
//! read, its page failing or malformed, leaves its stand-ins, which the
//! maintenance job sums up from the rows, as it would a segment saved
//! empty. Only the segments' count and the zones their counts left stale
//! are then off, and the zones stay right.

use std::sync::atomic::Ordering as AtomicOrdering;

use super::saved::SEGMENT_ZONES;
use super::{Slot, Zone, Zones};
use crate::sync::{lock, lock_builtin};

impl Zones {
    /// The slot of zone `at`, its segment read first if it is saved and
    /// not yet read.
    #[inline]
    pub(super) fn slot(&self, at: usize) -> Option<&Slot> {
        self.read_zone(at);
        self.slots.get(at)
    }

    /// Reads the segment of zone `at` if it is saved and not yet read.
    /// With no segment left unread it is one load, inlined, as every
    /// write and visibility check comes here.
    #[inline]
    pub(super) fn read_zone(&self, at: usize) {
        if self.unread.load(AtomicOrdering::Acquire) > 0 {
            self.read_segment(at.checked_div(SEGMENT_ZONES).unwrap_or(0));
        }
    }

    /// Reads every segment not yet read, before a pass over every zone.
    pub(super) fn read_all(&self) {
        let mut segment = 0;
        while self.unread.load(AtomicOrdering::Acquire) > 0 && segment < self.dirty.len() {
            self.read_segment(segment);
            segment = segment.saturating_add(1);
        }
    }

    /// Reads segment `segment` if it is saved and not yet read, and puts its
    /// zones in place of their stand-ins.
    #[cold]
    fn read_segment(&self, segment: usize) {
        if self.unread.load(AtomicOrdering::Acquire) == 0 {
            return;
        }
        let Ok(mut place) = lock(&self.place) else { return };
        let Some(place) = place.as_mut() else { return };
        let Some(flag) = place.unread.get_mut(segment).filter(|unread| **unread) else { return };
        *flag = false;
        let page = place.segments.get(segment).copied();
        // One that cannot be read keeps its stand-ins, to be summed up.
        let zones = page.and_then(|page| self.segment(place, page).ok()).unwrap_or_default();
        self.put_read(segment, zones);
        self.unread.fetch_sub(1, AtomicOrdering::AcqRel);
    }

    /// Puts `zones`, segment `segment`'s, in place of their stand-ins,
    /// with the counts of zones stale and unsettled taken down for each
    /// that is not. Zones past the table's are of no row, and left.
    fn put_read(&self, segment: usize, zones: Vec<Zone>) {
        let first = segment.saturating_mul(SEGMENT_ZONES);
        for (at, read) in (first..).zip(zones) {
            let Some(slot) = self.slots.get(at) else { break };
            let mut zone = lock_builtin(&slot.zone);
            if zone.stale() && !read.stale() {
                self.stale.fetch_sub(1, AtomicOrdering::AcqRel);
            }
            if zone.unsettled && !read.unsettled {
                self.unsettled.fetch_sub(1, AtomicOrdering::AcqRel);
            }
            slot.visible.store(u64::from(!read.unsettled), AtomicOrdering::Release);
            *zone = read;
        }
    }
}

// Unit tests that a table opened reads its zones a segment at a time, as
// each is first asked for (RULES.md R-TEST-1, R-TEST-7).
#[cfg(test)]
mod tests;
