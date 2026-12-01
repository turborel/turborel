//! \[DESIGN\] (RULES.md D1584) A graph's fingerprint, kept by the sequence
//! of the last change of its graph. Making one reads every node, so it is
//! made again only once the sequence moves, and a read whose part is cut
//! by it pays for it once a change. Copies that applied the same changes
//! in order are at the same sequence, so a sequence names one graph, and
//! one kept under it stays true until the next change.
//!
//! A writer beside the reader may change the graph while its fingerprint
//! is made. The sequence is read before and after, and the fingerprint is
//! kept only if the two are the same. A sequence of 0 is that of a graph no
//! logged change has reached, which is kept by no fingerprint, so a copy
//! whose changes are not yet numbered always makes its own.

use std::sync::Mutex;

use crate::sync::lock_builtin;

/// \[DESIGN\] (RULES.md D1584) A fingerprint and the sequence it is of.
#[derive(Default)]
pub(crate) struct KeptPrint {
    kept: Mutex<Option<(u64, u64)>>,
    /// What a test added to every fingerprint it gives.
    #[cfg(any(test, feature = "test-hooks"))]
    skewed: std::sync::atomic::AtomicU64,
}

impl KeptPrint {
    /// The fingerprint of the graph at the sequence `seq` gives, kept if
    /// it is the one kept, else made by `make` and kept if the sequence
    /// did not move meanwhile. None if `make` gives none.
    pub(crate) fn of(&self, seq: &dyn Fn() -> Option<u64>, make: &dyn Fn() -> Option<u64>) -> Option<u64> {
        #[cfg(any(test, feature = "test-hooks"))]
        let skewed = self.skewed.load(std::sync::atomic::Ordering::Relaxed);
        #[cfg(not(any(test, feature = "test-hooks")))]
        let skewed = 0_u64;
        self.kept(seq, make).map(|print| print.wrapping_add(skewed))
    }

    /// \[DESIGN\] (RULES.md D1584) Adds `by` to every fingerprint it gives
    /// from now on, for a test.
    #[cfg(any(test, feature = "test-hooks"))]
    pub(crate) fn skew(&self, by: u64) {
        self.skewed.fetch_add(by, std::sync::atomic::Ordering::Relaxed);
    }

    /// The fingerprint `of` gives, as its graph has it.
    fn kept(&self, seq: &dyn Fn() -> Option<u64>, make: &dyn Fn() -> Option<u64>) -> Option<u64> {
        let before = seq().filter(|s| *s > 0);
        if let Some(at) = before
            && let Some((kept_at, print)) = *lock_builtin(&self.kept)
            && kept_at == at
        {
            return Some(print);
        }
        let print = make()?;
        if let Some(at) = before
            && seq() == Some(at)
        {
            *lock_builtin(&self.kept) = Some((at, print));
        }
        Some(print)
    }
}

// Unit tests of the fingerprint kept by sequence (RULES.md R-TEST-1,
// R-TEST-8).
#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::KeptPrint;

    /// Verifies: [DESIGN] RULES.md D1584 (MC/DC). A fingerprint is kept
    /// under its sequence and given again while the sequence stays. A
    /// write moving the sequence makes it again. A sequence moving while it
    /// is made keeps none, and one of 0, or none, is never kept.
    #[test]
    fn a_fingerprint_is_kept_until_its_sequence_moves() {
        let kept = KeptPrint::default();
        let (seq, calls) = (Cell::new(3_u64), Cell::new(0_u32));
        let make = || {
            calls.set(calls.get() + 1);
            Some(u64::from(calls.get()) * 100)
        };
        assert_eq!(kept.of(&|| Some(seq.get()), &make), Some(100));
        assert_eq!(kept.of(&|| Some(seq.get()), &make), Some(100), "kept at the same sequence");
        assert_eq!(calls.get(), 1);
        seq.set(4);
        assert_eq!(kept.of(&|| Some(seq.get()), &make), Some(200), "a write invalidates it");
        let moving = Cell::new(9_u64);
        let moved = || {
            moving.set(moving.get() + 1);
            Some(moving.get())
        };
        assert_eq!(kept.of(&moved, &make), Some(300));
        assert_eq!(kept.of(&|| Some(10), &make), Some(400), "none kept while the sequence moved");
        assert_eq!(kept.of(&|| Some(0), &make), Some(500));
        assert_eq!(kept.of(&|| Some(0), &make), Some(600), "a sequence of 0 keeps none");
        assert_eq!(kept.of(&|| None, &make), Some(700), "nor does none");
        assert_eq!(kept.of(&|| Some(10), &|| None), Some(400), "the one kept at 10 still serves");
        assert_eq!(kept.of(&|| Some(5), &|| None), None, "a graph of no fingerprint gives none");
    }
}
