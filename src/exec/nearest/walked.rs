//! \[DESIGN\] (RULES.md D1584) A nearest read cut into shares of one whole
//! walk of its index's graph (`index/shares.rs`). Each node reading its
//! parts walks the graph once, as the read alone does, with the read's
//! filter, and keeps what the walk gives. Each of its morsels then takes
//! of those candidates its share's, by row, and fetches, measures and
//! ranks them as any part of the read does (`approx.rs`). So the walk is
//! made once on each node, and the fetching and measuring, which the rows
//! of the candidates cost, is cut among the parts.
//!
//! Every node walks the same graph, which its stamp shows, so every node's
//! candidates are those the read alone finds, and the shares of all the
//! parts hold each candidate once. A node whose graph's sequence moved
//! while it walked, as a writer beside it changed its graph, declines its
//! parts, and the read is run alone (RULES.md D1579).

use std::sync::{Arc, OnceLock};

use crate::error::Result;
use crate::index::{Index, Key, NeighbourEntries, Shares};
use crate::memory::{MemoryBudget, Reservation};
use crate::physical::NearestRead;
use crate::storage::RowId;

/// What a candidate costs, near enough, as the index's own are counted.
const CANDIDATE_BYTES: usize = crate::index::vector::CANDIDATE_BYTES;
/// What the walk's candidates reserve their memory as.
const WALKED: &str = "a whole walk's candidates";

/// The candidates of a whole walk, best first, and the memory they hold.
struct Found {
    candidates: Vec<(f64, Key, RowId)>,
    _held: Reservation,
}

/// What a walk found, none if it declined.
type Walk = Option<Arc<Found>>;

/// \[DESIGN\] (RULES.md D1584) A nearest read's shares of one whole walk,
/// and the walk, made by the first morsel that asks for it on this node.
pub(in crate::exec) struct Walked {
    shares: Shares,
    found: OnceLock<Result<Walk>>,
}

impl Walked {
    /// The shares of `read` through `index` cut at `cuts`. The outer none
    /// if the index does not walk the read, the inner none if it does and
    /// `cuts` are not its shares.
    pub(in crate::exec) fn of(index: &dyn Index, read: &NearestRead, cuts: &[Vec<u8>]) -> Option<Option<Walked>> {
        let approximation = read.cut_approximation()?;
        index.nearest_walk(read.position, &approximation)?;
        Some(Shares::of(cuts).map(|shares| Walked { shares, found: OnceLock::new() }))
    }

    /// The candidates of share `n` of the walk `walk` makes, made once of
    /// all the shares here, their memory reserved of `budget`. None if the
    /// walk declines, its candidates cannot be afforded, or `index`'s graph
    /// is no longer the one that was cut.
    ///
    /// # Errors
    ///
    /// The walk's first error, given to every share.
    pub(in crate::exec) fn share(
        &self,
        (index, budget): (&dyn Index, &Arc<MemoryBudget>),
        n: usize,
        walk: &mut dyn FnMut() -> Result<Option<NeighbourEntries>>,
    ) -> Result<Option<NeighbourEntries>> {
        let found = self.found.get_or_init(|| self.walked(index, budget, walk)).clone()?;
        let Some(found) = found else { return Ok(None) };
        let rows: Vec<Result<(f64, Key, RowId)>> =
            found.candidates.iter().filter(|(_, _, row)| self.shares.holds(n, *row)).map(|candidate| Ok(candidate.clone())).collect();
        Ok(Some(Box::new(rows.into_iter())))
    }

    /// The whole walk's candidates, none if it declined, they cannot be
    /// afforded, or the graph's sequence is not the cut's once it is made.
    fn walked(
        &self,
        index: &dyn Index,
        budget: &Arc<MemoryBudget>,
        walk: &mut dyn FnMut() -> Result<Option<NeighbourEntries>>,
    ) -> Result<Walk> {
        let Some(entries) = walk()? else { return Ok(None) };
        let candidates = entries.collect::<Result<Vec<_>>>()?;
        let (seq, _) = self.shares.stamp();
        if index.structure_seq() != Some(seq) {
            return Ok(None);
        }
        let Ok(held) = budget.reserve(candidates.len().saturating_mul(CANDIDATE_BYTES), WALKED) else { return Ok(None) };
        Ok(Some(Arc::new(Found { candidates, _held: held })))
    }
}
