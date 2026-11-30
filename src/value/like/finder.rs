//! \[DESIGN\] (RULES.md D1118) A piece of a pattern searched for in a
//! value, made once for the pattern. A search of the standard library's
//! makes its searcher again for each value it searches, and that making
//! is much of the cost of matching many short values.
//!
//! A value's piece is searched for by the portable body of the substring
//! search kernel (`kernels/portable/find.rs`), eight places at a time, or
//! by a database's kernels where a scan judges a value in place (RULES.md
//! D1358); a batch's values are searched all at once by a database's
//! kernels (`like/arena.rs`, RULES.md D1119).

use crate::kernels::Kernels;
use crate::kernels::portable::find::find_bytes;

/// A piece made to be searched for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Finder {
    /// The piece's bytes, never empty.
    piece: Vec<u8>,
}

impl Finder {
    /// The finder of `piece`; none of an empty one.
    pub(super) fn of(piece: &str) -> Option<Finder> {
        (!piece.is_empty()).then(|| Finder { piece: piece.as_bytes().to_vec() })
    }

    /// The piece's length in bytes.
    pub(super) fn len(&self) -> usize {
        self.piece.len()
    }

    /// The piece's bytes.
    pub(super) fn bytes(&self) -> &[u8] {
        &self.piece
    }

    /// The first place of `value` that holds the piece, if one does.
    pub(super) fn find(&self, value: &[u8]) -> Option<usize> {
        find_bytes(value, &self.piece)
    }

    /// As `find`, searched by `searched` (RULES.md D1358).
    pub(super) fn find_by(&self, value: &[u8], searched: &Searched<'_>) -> Option<usize> {
        searched.find(value, &self.piece)
    }
}

/// \[DESIGN\] (RULES.md D1358) A database's kernels as they search the
/// values a scan judges one at a time, and the places a step of their
/// search compares, asked once of them.
#[derive(Clone, Copy)]
pub struct Searched<'k> {
    /// The kernels.
    kernels: &'k dyn Kernels,
    /// The places a step of their search compares (`Kernels::find_block`).
    block: usize,
}

impl<'k> Searched<'k> {
    /// The search of `kernels`.
    pub fn of(kernels: &'k dyn Kernels) -> Searched<'k> {
        Searched { kernels, block: kernels.find_block() }
    }

    /// The first place of `value` that holds `piece`, if one does. It is
    /// found by the kernels if `value` holds one step of their search, the
    /// step's places and the piece's length less one. Else it is found by
    /// the portable body, as the kernels' search of it would be.
    fn find(&self, value: &[u8], piece: &[u8]) -> Option<usize> {
        if value.len() < self.block.saturating_add(piece.len()).saturating_sub(1) {
            return find_bytes(value, piece);
        }
        self.kernels.find_bytes(value, piece)
    }
}

impl std::fmt::Debug for Searched<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Searched").field("kernels", &self.kernels.name()).field("block", &self.block).finish()
    }
}

// Unit tests of the finder against a search a place at a time (RULES.md
// R-TEST-1, R-TEST-2).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] (RULES.md D1118) a piece is found at the first
    /// place that holds it, as the standard library's search finds it, or
    /// found nowhere, and an empty piece makes no finder.
    #[test]
    fn a_piece_is_found_where_a_search_finds_it() {
        for piece in ["a", "aba", "special", "€é"] {
            let finder = Finder::of(piece).unwrap_or_else(|| panic!("{piece:?}"));
            assert_eq!((finder.len(), finder.bytes()), (piece.len(), piece.as_bytes()));
            for value in ["", "ab", "xxxxxxxxaba", "furiously special packages", "x€éz", "spec"] {
                assert_eq!(finder.find(value.as_bytes()), value.find(piece), "{piece:?} in {value:?}");
            }
        }
        assert_eq!(Finder::of(""), None, "an empty piece");
    }

    /// Kernels of a step of 32 places that search as the portable body
    /// does and count their searches.
    #[derive(Default)]
    struct Stepped(std::sync::atomic::AtomicUsize);

    impl Kernels for Stepped {
        fn name(&self) -> &'static str {
            "STEPPED"
        }
        fn find_bytes(&self, haystack: &[u8], needle: &[u8]) -> Option<usize> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            find_bytes(haystack, needle)
        }
        fn find_block(&self) -> usize {
            32
        }
    }

    /// Verifies: [DESIGN] (RULES.md D1358) a value shorter than one step of
    /// the kernels' search, its places and the piece's length less one, is
    /// searched by the portable body, and one of that length or longer by
    /// the kernels; either finds the place the portable body finds. Of
    /// kernels whose search is the portable body, every value is searched
    /// by them.
    #[test]
    fn a_value_too_short_for_a_step_is_searched_by_the_portable_body() {
        let finder = Finder::of("needle").unwrap();
        let kernels = Stepped::default();
        let searched = Searched::of(&kernels);
        let at = |len: usize| {
            let mut value = vec![b'x'; len];
            value[len.saturating_sub(6)..].copy_from_slice(b"needle");
            value
        };
        // A step of 32 places and a piece of 6 bytes.
        let block: usize = 37;
        for (len, by_kernels) in [(6, 0), (block.saturating_sub(1), 0), (block, 1), (block.saturating_add(1), 2)] {
            let value = at(len);
            assert_eq!(finder.find_by(&value, &searched), Some(len.saturating_sub(6)), "{len} bytes");
            assert_eq!(kernels.0.load(std::sync::atomic::Ordering::Relaxed), by_kernels, "{len} bytes: by the kernels so far");
        }
        let portable = crate::kernels::Portable;
        assert_eq!(finder.find_by(&at(6), &Searched::of(&portable)), Some(0), "the portable kernels, of any length");
    }
}
