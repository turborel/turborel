//! \[DESIGN\] (RULES.md D1438) A table's set functions fed runs of rows of
//! one group each, a run a group (`states/typed/ran.rs`), where every
//! one of them takes them so. No row is listed for its group, and each
//! function adds each run once.

use super::GroupTable;
use super::states::Ran;
use crate::error::Result;
use crate::exec::Runner;
use crate::exec::batch::Taken;
use crate::storage::Batch;
use crate::storage::mask::index;

impl GroupTable {
    /// \[DESIGN\] (RULES.md D1438) Whether each of its set functions, one
    /// at least, takes runs of `batch`'s rows as `taken` says it takes a
    /// row.
    pub(in crate::exec) fn takes_ran(&self, batch: &Batch, taken: &[Taken]) -> bool {
        let each = self.states.len() == taken.len() && self.states.iter().zip(taken).all(|(states, take)| states.takes_runs((batch, take)));
        !self.aggs.is_empty() && each
    }

    /// \[DESIGN\] (RULES.md D1438) Feeds each of `runs` of `batch`'s rows
    /// to its group, each set function as `taken` says, one that takes
    /// them so (`takes_ran`), warnings heard by `runner`. Its rows are
    /// counted taken.
    ///
    /// # Errors
    ///
    /// A sum past 128 bits.
    pub(in crate::exec) fn feed_ran(&mut self, runs: &[Ran], batch: &Batch, taken: &[Taken], runner: &Runner) -> Result<()> {
        let rows = runs.iter().fold(0_usize, |rows, &(_, from, to)| rows.saturating_add(index(to.saturating_sub(from))));
        self.taken = self.taken.saturating_add(rows);
        for (states, take) in self.states.iter_mut().zip(taken) {
            states.feed_runs(runs, (batch, take), runner)?;
        }
        Ok(())
    }
}

// Unit tests that runs are fed as rows are (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
