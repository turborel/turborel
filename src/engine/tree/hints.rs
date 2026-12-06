//! \[DESIGN\] Where a row's entry was last seen, handed from one tree to
//! another on one thread (RULES.md D500). A table's tree notes the leaf it
//! wrote a row into, and a scan of it the leaf it read one from; an index
//! entry written next for that row keeps the leaf as its hint. An index
//! read notes each entry's hint, and the table's read of that row tries
//! the leaf first (`near.rs`).
//!
//! A statement writes a row and then its index entries, and reads an index
//! entry and then its row, on one thread, so the note is read just after it
//! is made, and a few kept per thread are enough. A note is only a guess.
//! A note of another table's row of the same id, or of a leaf since split
//! or freed, costs one page looked at, never a wrong answer, as a leaf is
//! checked before it is trusted.
//!
//! A read that went past its row's stale hint tells the leaf that
//! answered it here too, and the index that lent the entry takes it as
//! the entry's hint (RULES.md D3870).

use std::cell::{Cell, RefCell};

/// \[DESIGN\] The notes kept per thread. They cover the rows read or written
/// by one statement step, with room for the reads a scan runs ahead.
const KEPT: usize = 16;
/// No leaf. Page 0 is the pager's own, never a node's.
pub(crate) const NO_LEAF: u64 = 0;

/// A thread's notes, the newest at `next - 1`.
struct Notes {
    rows: [u64; KEPT],
    leaves: [u64; KEPT],
    next: usize,
}

std::thread_local! {
    static NOTES: RefCell<Notes> = const { RefCell::new(Notes { rows: [0; KEPT], leaves: [NO_LEAF; KEPT], next: 0 }) };
    /// \[DESIGN\] (RULES.md D3870) The last row a read went past its stale
    /// hint for, the hint it was noted with, and the leaf that answered.
    static STALE: Cell<Option<(u64, u64, u64)>> = const { Cell::new(None) };
}

/// \[DESIGN\] (RULES.md D3870) Tells that a read of row `row` through its
/// entry's hint found the hint stale, or none, and was answered in leaf
/// `leaf`, which holds the row or, for a row not in the tree, its range,
/// so the index that gave the entry may give it that leaf. The hint the
/// row is noted with is kept beside it.
pub(crate) fn found_stale(row: u64, leaf: u64) {
    let was = noted(row).unwrap_or(NO_LEAF);
    STALE.with(|stale| stale.set(Some((row, was, leaf))));
}

/// The leaf that answered a read of row `row` past its stale hint, if the
/// last read so told was of `row` and the row is noted still with the
/// hint it was read by. A write of the row since notes the leaf it put it
/// in, which is newer, and then none is given. What was told is taken,
/// whichever row it was of, so it is answered once.
pub(crate) fn take_stale(row: u64) -> Option<u64> {
    let (of, was, leaf) = STALE.with(|stale| if stale.get().is_some() { stale.take() } else { None })?;
    (of == row && noted(row).unwrap_or(NO_LEAF) == was).then_some(leaf)
}

/// Notes that row `row`'s entry is in leaf `leaf`.
pub(crate) fn note(row: u64, leaf: u64) {
    NOTES.with(|notes| {
        // Only a note of this thread can hold the notes, and it never calls
        // back in. If one does, no note is kept, which costs a guess.
        let Ok(mut held) = notes.try_borrow_mut() else { return };
        let Notes { rows, leaves, next } = &mut *held;
        if let (Some(r), Some(l)) = (rows.get_mut(*next), leaves.get_mut(*next)) {
            (*r, *l) = (row, leaf);
        }
        *next = next.saturating_add(1).checked_rem(KEPT).unwrap_or_default();
    });
}

/// The leaf last noted for row `row` on this thread, if one was.
pub(crate) fn leaf_of(row: u64) -> Option<u64> {
    noted(row).filter(|&leaf| leaf != NO_LEAF)
}

/// \[DESIGN\] (RULES.md D3718) What was last noted for row `row` on this
/// thread, `NO_LEAF` too, if anything was. A read through an index entry
/// with no hint notes `NO_LEAF`, which tells it from a read through none.
pub(crate) fn noted(row: u64) -> Option<u64> {
    NOTES.with(|notes| {
        let notes = notes.try_borrow().ok()?;
        // Newest first, so a row noted again is found at its latest leaf.
        (1..=KEPT).find_map(|back| {
            let at = notes.next.checked_add(KEPT)?.checked_sub(back)?.checked_rem(KEPT)?;
            (notes.rows.get(at) == Some(&row)).then(|| notes.leaves.get(at).copied()).flatten()
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D500. A row's noted leaf is found, the
    /// latest of two notes of one row first. A row not noted, noted with no
    /// leaf, or pushed out by `KEPT` notes after it has none.
    #[test]
    fn notes_keep_the_latest_leaf_of_a_row() {
        note(7, 70);
        note(8, 80);
        note(7, 71);
        assert_eq!((leaf_of(7), leaf_of(8), leaf_of(9)), (Some(71), Some(80), None));
        note(9, NO_LEAF);
        assert_eq!(leaf_of(9), None);
        for row in 100..100 + u64::try_from(KEPT).unwrap() {
            note(row, row);
        }
        assert_eq!((leaf_of(7), leaf_of(100)), (None, Some(100)));
    }

    /// Verifies: [DESIGN] RULES.md D3718. A row noted with no leaf has a
    /// note of none, told from a row never noted, which has no note. A row
    /// noted with a leaf has it.
    #[test]
    fn a_note_of_no_leaf_is_told_from_none() {
        note(31, NO_LEAF);
        note(32, 320);
        assert_eq!((noted(31), noted(32), noted(33)), (Some(NO_LEAF), Some(320), None));
        assert_eq!(leaf_of(31), None, "no leaf to read");
    }

    /// Verifies: [DESIGN] RULES.md D3870. A read that found its row past a
    /// stale hint tells the leaf once, to a taker of that row alone. A take
    /// of another row takes it all the same. A write of the row since the
    /// read, noting the leaf it put the row in, leaves nothing to give.
    #[test]
    fn a_stale_hint_is_told_once_and_only_of_its_row() {
        note(41, 4);
        found_stale(41, 40);
        assert_eq!((take_stale(41), take_stale(41)), (Some(40), None), "told once");
        note(42, 4);
        found_stale(42, 40);
        assert_eq!((take_stale(43), take_stale(42)), (None, None), "taken by another row's take");
        note(44, 4);
        found_stale(44, 40);
        note(44, 50);
        assert_eq!(take_stale(44), None, "written since, at a newer leaf");
    }
}
