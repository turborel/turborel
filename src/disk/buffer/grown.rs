//! \[DESIGN\] A list that grows in place (RULES.md D2521). The buffer
//! pool's frames, its eviction policies' marks by frame and the like are
//! read by index on every hit, without a lock, and a frame is never moved
//! while a thread holds a reference to it. So a pool that grows as
//! STORAGE.POOL_BYTES rises cannot make its list anew. This one keeps the
//! places it was made with as one slice, which every read of those finds as
//! a plain slice's would, and each growth after in a segment of its own,
//! never moved and never freed while the list lives.
//!
//! Segment `k` after the first holds `first × 2^k` places, so the segments
//! together double the places each time, and a place past the first is
//! found by its quotient by the first's length. Places are made whole as
//! a segment is, and the list says how many there are. What a place holds
//! past what its owner uses, as a shrunk pool's frames past its bound, is
//! the owner's to ignore.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::sync::lock_builtin;

/// \[DESIGN\] The segments after the first. Each doubles the places, so
/// this many reach `2^SEGMENTS` times the first's, past any memory.
const SEGMENTS: usize = 48;

/// \[DESIGN\] A list that grows in place, as the module says.
pub(crate) struct Grown<T> {
    first: Box<[T]>,
    more: [OnceLock<Box<[T]>>; SEGMENTS],
    /// The places made, the first's and every segment's.
    made: AtomicUsize,
    /// Held while a segment is made, so two growths make it once.
    growing: Mutex<()>,
}

impl<T> Grown<T> {
    /// A list of `len` places, place `i` made by `make(i)`.
    pub(crate) fn new(len: usize, make: impl Fn(usize) -> T) -> Grown<T> {
        Grown {
            first: (0..len).map(&make).collect(),
            more: std::array::from_fn(|_| OnceLock::new()),
            made: AtomicUsize::new(len),
            growing: Mutex::new(()),
        }
    }

    /// The places made.
    pub(crate) fn len(&self) -> usize {
        self.made.load(Ordering::Acquire)
    }

    /// Place `i`, if it is made.
    #[inline]
    pub(crate) fn get(&self, i: usize) -> Option<&T> {
        if let Some(found) = self.first.get(i) {
            return Some(found);
        }
        self.beyond(i)
    }

    /// Place `i`, past the first segment, if it is made. It is kept out of
    /// line so `get`, read on every hit, stays small enough to be inlined.
    #[inline(never)]
    fn beyond(&self, i: usize) -> Option<&T> {
        let (segment, at) = place(self.first.len(), i)?;
        self.more.get(segment)?.get()?.get(at)
    }

    /// Makes places until there are `len` at least, each by `make` of its
    /// index, a segment at a time. It says how many there are then, fewer
    /// than `len` only past `SEGMENTS` or of a list made empty.
    pub(crate) fn grow_to(&self, len: usize, make: impl Fn(usize) -> T) -> usize {
        let _growing = lock_builtin(&self.growing);
        let first = self.first.len();
        let mut count = self.len();
        while count < len {
            let Some((segment, _)) = place(first, count) else { break };
            let Some(slot) = self.more.get(segment) else { break };
            let size = first.checked_shl(u32::try_from(segment).unwrap_or(u32::MAX)).unwrap_or(0);
            if size == 0 {
                break;
            }
            let _set = slot.set((count..count.saturating_add(size)).map(&make).collect());
            count = count.saturating_add(size);
            self.made.store(count, Ordering::Release);
        }
        count
    }

    /// Each place made, in order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &T> {
        self.first.iter().chain(self.more.iter().filter_map(OnceLock::get).flat_map(|s| s.iter()))
    }
}

impl<T> std::fmt::Debug for Grown<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Grown").field("made", &self.len()).finish_non_exhaustive()
    }
}

/// The segment after the first, and the place in it, of place `i` of a
/// list whose first segment holds `first` places, `i` past them.
fn place(first: usize, i: usize) -> Option<(usize, usize)> {
    let ratio = i.checked_div(first)?;
    let segment = usize::try_from(ratio.checked_ilog2()?).ok()?;
    let start = first.checked_shl(u32::try_from(segment).ok()?)?;
    Some((segment, i.checked_sub(start)?))
}

// Unit tests of the places a list finds as it grows (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D2521. A list grown finds every place by
    /// its index, those it was made with and each segment's, and none past
    /// what it made. A place found before a growth is the same one after.
    /// Growing to fewer than it holds makes nothing.
    #[test]
    fn a_list_grows_in_place() {
        let list = Grown::new(3, |i| i);
        let before: *const usize = list.get(2).unwrap();
        assert_eq!(list.get(3), None);
        assert_eq!(list.grow_to(10, |i| i), 12, "segments of 3, 6");
        assert!((0..12).all(|i| list.get(i) == Some(&i)), "each place by its index");
        assert_eq!(list.get(12), None);
        assert!(std::ptr::eq(before, list.get(2).unwrap()), "never moved");
        assert_eq!(list.grow_to(5, |_| 99), 12, "nothing made");
        assert_eq!(list.iter().copied().collect::<Vec<_>>(), (0..12).collect::<Vec<_>>());
        assert_eq!(Grown::new(0, |i| i).grow_to(4, |i| i), 0, "an empty list cannot double");
        assert_eq!(place(3, 5), Some((0, 2)));
        assert_eq!(place(3, 6), Some((1, 0)));
    }
}
