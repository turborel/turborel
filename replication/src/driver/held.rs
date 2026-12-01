//! The records a driver holds after its first position, found by
//! position, let go as its journal lets them go, and their bytes (RULES.md
//! D1231).

use turborel::error::Result;
use turborel::log::marks::place;

use super::Core;
use crate::Lsn;

impl Core {
    /// The index among the records held of the record at `at`. It is none
    /// if `at` is let go. For the position after the last it is the index
    /// after the last.
    pub(super) fn index(&self, at: Lsn) -> Option<usize> {
        usize::try_from(at.0.checked_sub(self.first.0)?.checked_sub(1)?).ok()
    }

    /// The op-number, the last position held.
    pub(super) fn op(&self) -> Lsn {
        Lsn(self.first.0.saturating_add(u64::try_from(self.records.len()).unwrap_or(u64::MAX)))
    }

    /// The records through `through` let go, as the journal lets them go.
    pub(super) fn retain(&mut self, through: Lsn) -> Result<()> {
        self.journal.retain(through)?;
        if through > self.first {
            let gone = self.index(through).map_or(self.records.len(), |n| n.saturating_add(1)).min(self.records.len());
            self.records.drain(..gone);
            self.marks.drain_front(gone);
            self.first = through;
        } else if through < self.first {
            // The log begun again before where it was let go. A state
            // transfer's records follow, none known given yet (RULES.md D1413).
            self.delivered = self.delivered.min(through);
            self.records.clear();
            self.marks.drain_front(self.marks.len());
            self.first = through;
        }
        Ok(())
    }

    /// The position after the last held, a log's end.
    pub(super) fn end(&self) -> Lsn {
        position(self.first, self.records.len())
    }

    /// The bytes of the records held from `from` to `to`. Those let go
    /// before them count as before the first (RULES.md D1231).
    pub(super) fn bytes_between(&self, from: Lsn, to: Lsn) -> u64 {
        let first = self.first.0.saturating_add(1);
        self.marks.between(place(first, from.0), place(first, to.0))
    }
}

/// The position of the record at `index` among the records held after
/// `first`.
pub(super) fn position(first: Lsn, index: usize) -> Lsn {
    Lsn(first.0.saturating_add(u64::try_from(index).unwrap_or(u64::MAX)).saturating_add(1))
}
