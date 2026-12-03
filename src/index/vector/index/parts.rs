//! \[EXTENSION\] A vector index's approximate search, whole or a part of
//! it (RULES.md D1579, D1580). The query's vector and request are worked
//! out once, the engine searches with the query's filter asked of each
//! candidate outside its locks, and the candidates are given once a row,
//! their memory reserved of the budget.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::{CANDIDATE_BYTES, CANDIDATES, Engine, VectorIndex};
use crate::error::{Code, Result};
use crate::index::vector::ask::Ask;
use crate::index::vector::column::entry_key;
use crate::index::vector::options::serves;
use crate::index::{Approximation, Index, NearestQuery, NeighbourEntries, Round, RowFilter, Shares, Walk, share_cuts, walks_alike};
use crate::memory::MemoryBudget;

/// An engine's search of a query's vector and request, its filter given.
pub(super) type Run<'a, T> = &'a mut dyn FnMut(&[f32], &Ask, Option<&mut dyn FnMut(u64) -> bool>) -> Result<Option<T>>;

impl<E: Engine> VectorIndex<E> {
    /// The vector and request of `query`'s approximate search, or none if
    /// it asks none of this index. None too while the index holds a run of
    /// its whole structure begun and not ended, as it then holds part of
    /// it, so every search of it declines (RULES.md D1584).
    pub(super) fn asked(&self, query: &NearestQuery) -> Option<(Vec<f32>, Ask)> {
        if self.engine().whole_run() == Some(false) {
            return None;
        }
        let (Some(approximation), Some(call)) = (query.approximate.as_ref(), query.metric.as_deref()) else { return None };
        let q = self.column.query(&query.value).filter(|_| serves(&self.metric, self.normalized, call))?;
        let mut ask = self.ask_of(approximation);
        ask.radius = ask.radius.map(|r| self.radius(call, r, &q));
        Some((q, ask))
    }

    /// The request of `approximation` of this index, its radius as asked.
    fn ask_of(&self, approximation: &Approximation) -> Ask {
        let accuracy = Some(self.accuracy.load(Ordering::Relaxed)).filter(|a| *a > 0);
        Ask::of(approximation).of_index(accuracy)
    }

    /// \[DESIGN\] (RULES.md D1584) What its engine's whole walk for
    /// `approximation` expands and gives, if it walks.
    pub(super) fn walk_of(&self, approximation: &Approximation) -> Option<Walk> {
        self.engine().walk(&self.ask_of(approximation))
    }

    /// \[DESIGN\] (RULES.md D1580, D1518) What the first round of its
    /// engine's search in rounds for `approximation` reads, if it searches
    /// so.
    pub(super) fn round_of(&self, approximation: &Approximation) -> Option<Round> {
        self.engine().round(&self.ask_of(approximation))
    }

    /// \[DESIGN\] (RULES.md D1584) The cuts of `query`'s whole walk into
    /// up to `most` shares, no more than the candidates it gives, stamped
    /// with its graph's sequence and fingerprint. None if it is not cut.
    pub(super) fn share_cuts(&self, query: &NearestQuery, most: usize) -> Option<Vec<Vec<u8>>> {
        let (_, ask) = self.asked(query)?;
        let walk = self.engine().walk(&ask)?;
        let seq = self.engine().structure_seq()?;
        share_cuts(most.min(walk.given), (seq, self.fingerprint()?))
    }

    /// \[DESIGN\] (RULES.md D1584) The candidates of share `n` of
    /// `query`'s whole walk cut at `cuts`, those of the whole walk whose
    /// rows the share holds. None if the cuts are not shares or the walk
    /// declines. The cuts' stamp is checked once by whoever was told them
    /// (`Index::nearest_holds`).
    pub(super) fn share(
        &self,
        query: &NearestQuery,
        filter: Option<&mut dyn RowFilter>,
        (cuts, n): (&[Vec<u8>], usize),
    ) -> Result<Option<Vec<(f32, u64)>>> {
        let Some(shares) = Shares::of(cuts) else { return Ok(None) };
        let Some(found) = self.candidates(query, filter)? else { return Ok(None) };
        Ok(Some(found.into_iter().filter(|(_, row)| shares.holds(n, *row)).collect()))
    }

    /// \[DESIGN\] (RULES.md D1584) Whether its graph is the one that cut
    /// `cuts`, of its sequence and then its fingerprint.
    pub(super) fn holds(&self, cuts: &[Vec<u8>]) -> bool {
        let Some(shares) = Shares::of(cuts) else { return false };
        walks_alike(self.engine().structure_seq(), &mut || self.fingerprint(), shares.stamp())
    }

    /// The candidates of an approximate search, or none to decline.
    pub(super) fn candidates(&self, query: &NearestQuery, filter: Option<&mut dyn RowFilter>) -> Result<Option<Vec<(f32, u64)>>> {
        self.run(query, filter, &mut |q, ask, f| self.engine().search(q, ask, f).map(Some))
    }

    /// The cuts of `query`'s approximate search into up to `most` parts,
    /// as its engine cuts it.
    pub(super) fn part_cuts(&self, query: &NearestQuery, most: usize) -> Option<Vec<Vec<u8>>> {
        let (q, ask) = self.asked(query)?;
        self.engine().part_cuts(&q, &ask, most)
    }

    /// The candidates of part `part` of `query`'s approximate search, or
    /// none if its engine declines it.
    pub(super) fn part(
        &self,
        query: &NearestQuery,
        filter: Option<&mut dyn RowFilter>,
        part: (&[Vec<u8>], usize),
    ) -> Result<Option<Vec<(f32, u64)>>> {
        self.run(query, filter, &mut |q, ask, f| self.engine().part(q, ask, f, part))
    }

    /// `run` of `query`'s vector and request, `filter` asked of each
    /// candidate. After its first error the filter is asked nothing more,
    /// the search, admitting nothing, ends, and the error is returned. A
    /// search whose memory is refused declines, so the read, budgeted as
    /// it is, reads the table instead (D38).
    pub(super) fn run<T>(&self, query: &NearestQuery, filter: Option<&mut dyn RowFilter>, run: Run<'_, T>) -> Result<Option<T>> {
        let Some((q, ask)) = self.asked(query) else { return Ok(None) };
        let mut failed = None;
        let found = match filter {
            Some(f) => {
                let key = entry_key();
                let mut admits = |row: u64| {
                    if failed.is_some() {
                        return false;
                    }
                    f.admits(&key, row).unwrap_or_else(|error| {
                        failed = Some(error);
                        false
                    })
                };
                run(&q, &ask, Some(&mut admits))
            }
            None => run(&q, &ask, None),
        };
        if let Some(error) = failed {
            return Err(error);
        }
        match found {
            Err(error) if error.code == Code::Resources => Ok(None),
            other => other,
        }
    }

    /// `found` as the index's candidates, once a row, their memory
    /// reserved of `budget`; none if it is refused.
    pub(super) fn streamed(self: Arc<Self>, mut found: Vec<(f32, u64)>, budget: &Arc<MemoryBudget>) -> Option<NeighbourEntries> {
        let mut seen = std::collections::HashSet::with_capacity(found.len());
        found.retain(|(_, row)| seen.insert(*row));
        let reservation = budget.reserve(found.len().saturating_mul(CANDIDATE_BYTES), CANDIDATES).ok()?;
        let key = entry_key();
        Some(Box::new(found.into_iter().map(move |(distance, row)| {
            let _held = (&self, &reservation);
            Ok((f64::from(distance), key.clone(), row))
        })))
    }
}
