//! \[DESIGN\] (RULES.md D1580, D1579) A nearest read whose index searches
//! the k nearest in rounds. Its first round is cut as its index cuts the
//! search (`Index::nearest_cuts`), a part a list. Each part gives the
//! least candidates of its list its filter took, as the serial search
//! keeps them, and its tally. The asker asks after each round whether the
//! serial search stops within the lists read or which lists the next
//! round reads (`engine/ivf/rounds.rs`), then gives the least of the lists
//! before the stop as the index's candidates.

use std::sync::Arc;

use super::{NearestQuery, NeighbourEntries, RowFilter};
use crate::engine::ivf::{Rounded, Widened};
use crate::error::Result;
use crate::memory::MemoryBudget;
use crate::storage::Tally;

/// \[DESIGN\] (RULES.md D1580, D1518) What the first round of a search in
/// rounds reads, as the costing weighs its parts
/// (`physical/parallel/rounds.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Round {
    /// The lists it reads, a part each.
    pub lists: usize,
    /// The live entries those lists hold, about, each measured and, of an
    /// in-filter, its row fetched and checked.
    pub entries: usize,
    /// The lists of the index, which later rounds read no more than.
    pub all: usize,
    /// The live entries of the index.
    pub live: usize,
    /// The dimensions of each entry's vector.
    pub dims: usize,
    /// How its lists hold each entry, which its cost to measure follows.
    pub coded: Coded,
}

/// \[DESIGN\] (RULES.md D1580) How an index's lists hold each entry, its
/// full vector or a quantizer's code of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coded {
    /// The full vector.
    Full,
    /// SQ8's byte a dimension.
    Scalar,
    /// PQ's code.
    Product,
    /// BQ's bit a dimension.
    Binary,
}

impl Coded {
    /// The coding of a quantizer named `name`, or the full vector of none.
    /// A quantizer of another name, none built in, counts as the full
    /// vector.
    pub fn of(name: Option<&str>) -> Coded {
        use crate::vector::quantizer::{BQ, PQ, SQ8};
        match name {
            Some(n) if n.eq_ignore_ascii_case(SQ8) => Coded::Scalar,
            Some(n) if n.eq_ignore_ascii_case(PQ) => Coded::Product,
            Some(n) if n.eq_ignore_ascii_case(BQ) => Coded::Binary,
            _ => Coded::Full,
        }
    }
}

/// \[DESIGN\] (RULES.md D1580) An index's search of the k nearest in
/// rounds, as the module says.
pub trait NearestRounds: Send + Sync {
    /// Part `n` of a round of `query`'s search cut at `cuts`, of the
    /// candidates `filter` admits. None if it cannot be cut so, the query
    /// asks no search in rounds, or its memory is refused.
    ///
    /// # Errors
    ///
    /// As `Index::nearest_part`.
    fn round_part(&self, query: &NearestQuery, filter: Option<&mut dyn RowFilter>, part: (&[Vec<u8>], usize)) -> Result<Option<Rounded>>;
    /// Where `query`'s search stands after the lists of `tallies`, read in
    /// its order from the first. None if the query asks no search in
    /// rounds.
    ///
    /// # Errors
    ///
    /// As `Index::nearest_cuts`'s search.
    fn widened(&self, query: &NearestQuery, tallies: &[Tally]) -> Result<Option<Widened>>;
    /// `found` as its candidates, once a row, their memory reserved of
    /// `budget`; none if it is refused.
    fn entries(self: Arc<Self>, found: Vec<(f32, u64)>, budget: &Arc<MemoryBudget>) -> Option<NeighbourEntries>;
}
