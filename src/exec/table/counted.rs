//! \[DESIGN\] (RULES.md D1391) The one group of a grouping by no column of
//! a table's groups, a row each, whose set functions are each COUNT(*) or
//! COUNT of one of the table's grouping columns, as COUNT(DISTINCT x) of
//! no GROUP BY is made (RULES.md D340, D1219). COUNT(*) of them is how
//! many groups the table holds, and COUNT of a grouping column how many
//! of their keys are not null in it, which its lane tells. So no batch is
//! made of the groups, no text of a key copied and no row fed. The group
//! is made and given its counts, those the same rows would have fed it.

use super::states::{States, Typed};
use super::{GroupTable, Key, Seed, hash_values};
use crate::exec::batch::Taken;
use crate::logical::AggCall;
use crate::storage::mask::index;

impl GroupTable {
    /// \[DESIGN\] (RULES.md D1391) The table of the one group that `aggs`,
    /// taking `taken` of a batch of its groups, make of its groups grouped
    /// by no column, hashed by `seed`, numbered by its first group, or none
    /// of no group. It is none, nothing made, unless each of `aggs` is COUNT(*)
    /// or COUNT of a grouping column and its states a column of counts.
    pub(in crate::exec) fn counted_of(&self, (taken, aggs): (&[Taken], &[AggCall]), seed: &Seed) -> Option<GroupTable> {
        let counts = taken.iter().map(|take| self.count_of(take)).collect::<Option<Vec<usize>>>()?;
        let mut table = GroupTable::new(0, aggs, seed, usize::MAX);
        // Each set function a COUNT, as its states are a column of counts.
        if !table.states.iter().all(|states| matches!(states, States::Typed(Typed::Count(_)))) {
            return None;
        }
        let Some(&first) = self.firsts.first() else { return Some(table) };
        let g = index(table.make(hash_values(seed, &[]), Key::Values(&[]), first));
        for (states, n) in table.states.iter_mut().zip(counts) {
            if let States::Typed(Typed::Count(held)) = states
                && let Some(count) = held.get_mut(g)
            {
                *count = i64::try_from(n).unwrap_or(i64::MAX);
            }
        }
        Some(table)
    }

    /// What a COUNT taking `take` of a batch of its groups counts of them,
    /// if it takes rows or a grouping column.
    fn count_of(&self, take: &Taken) -> Option<usize> {
        match take {
            Taken::Count => Some(self.firsts.len()),
            Taken::Column(at) => self.keys.not_null_in(*at),
            Taken::Expr(_) | Taken::Kept(_) => None,
        }
    }
}

// Unit tests that the counts of a table's groups are those its rows give,
// of nulls, of no group, and of COUNT(*) beside COUNT (RULES.md
// R-TEST-1).
#[cfg(test)]
mod tests;
