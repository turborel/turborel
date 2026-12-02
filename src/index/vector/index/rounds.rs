//! \[DESIGN\] (RULES.md D1580) A vector index's search of the k nearest in
//! rounds (`index/rounds.rs`), as its engine searches so. The query's
//! vector and request are worked out as for any of its searches, and the
//! filter is asked of each candidate outside the engine's locks.

use std::sync::Arc;

use super::{Engine, VectorIndex};
use crate::engine::ivf::{Rounded, Widened};
use crate::error::Result;
use crate::index::vector::ask::Ask;
use crate::index::{NearestQuery, NearestRounds, NeighbourEntries, RowFilter};
use crate::memory::MemoryBudget;
use crate::storage::Tally;

/// \[DESIGN\] (RULES.md D1580) What an engine that searches the k nearest
/// in rounds does (`engine/ivf/rounds.rs`).
pub(crate) trait EngineRounds {
    /// Part `n` of a round of its search for `ask` near `query`, cut at
    /// `cuts`, of the candidates `filter` admits. None if it cannot be cut
    /// so, or `ask` is of a radius.
    ///
    /// # Errors
    ///
    /// As `Engine::search`.
    fn round_part(
        &self,
        query: &[f32],
        ask: &Ask,
        filter: Option<&mut dyn FnMut(u64) -> bool>,
        part: (&[Vec<u8>], usize),
    ) -> Result<Option<Rounded>>;
    /// Where that search stands after the lists of `tallies`. None if
    /// `ask` is of a radius.
    ///
    /// # Errors
    ///
    /// As `Engine::search`.
    fn widened(&self, query: &[f32], ask: &Ask, tallies: &[Tally]) -> Result<Option<Widened>>;
}

impl<E: Engine> VectorIndex<E> {
    /// It as an index searching `query` in rounds, if its engine searches
    /// so and `query` asks the k nearest of it.
    pub(super) fn rounded(self: Arc<Self>, query: &NearestQuery) -> Option<Arc<dyn NearestRounds>> {
        self.engine().rounds()?;
        let (_, ask) = self.asked(query)?;
        if ask.radius.is_some() {
            return None;
        }
        Some(self)
    }
}

impl<E: Engine> NearestRounds for VectorIndex<E> {
    fn round_part(&self, query: &NearestQuery, filter: Option<&mut dyn RowFilter>, part: (&[Vec<u8>], usize)) -> Result<Option<Rounded>> {
        let Some(rounds) = self.engine().rounds() else { return Ok(None) };
        self.run(query, filter, &mut |q, ask, f| rounds.round_part(q, ask, f, part))
    }
    fn widened(&self, query: &NearestQuery, tallies: &[Tally]) -> Result<Option<Widened>> {
        let (Some(rounds), Some((q, ask))) = (self.engine().rounds(), self.asked(query)) else { return Ok(None) };
        rounds.widened(&q, &ask, tallies)
    }
    fn entries(self: Arc<Self>, found: Vec<(f32, u64)>, budget: &Arc<MemoryBudget>) -> Option<NeighbourEntries> {
        self.streamed(found, budget)
    }
}
