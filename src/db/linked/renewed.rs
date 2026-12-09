//! \[DESIGN\] (RULES.md D4317) The indexes a change of definitions makes
//! anew whose structure the log holds. An ALTER TABLE that gives a table a
//! new generation of its storage makes each of its indexes new, and its
//! rows are copied into them by its transaction's own writes. No sink takes
//! the changes those writes make, as the new index is linked to no log, and
//! a copy following makes none of its own of an index whose structure the
//! log holds. So the copy would hold none of its entries.
//!
//! So the primary links each such index to its log as its transaction's
//! definitions are published, its first run its whole structure, as CREATE
//! INDEX links one once built. The run follows the commit in the log, so a
//! copy has made the index anew by then and takes the run in place of what
//! it holds. A copy following tells each such index it makes to follow and
//! to hold a run begun, as a replayed CREATE INDEX does, so it is read by no
//! search until the run comes, and is built of its rows if it is promoted
//! first (`Database::build_cut_runs`).

use std::sync::Arc;

use super::super::alter::Made;
use super::super::ddl::Dropped;
use super::super::State;
use crate::error::Result;
use crate::index::Index;
use crate::log::record::Change;

/// The indexes a change made anew whose structure the log holds, by name.
pub(in crate::db) type Renewed = Vec<(String, Arc<dyn Index>)>;

impl State {
    /// Makes `change` as `apply_change` does, with `made` if given, and
    /// gives what it took away and the indexes it made anew whose structure
    /// the log holds.
    ///
    /// # Errors
    ///
    /// As `apply_change`.
    pub(in crate::db) fn apply_renewing(&mut self, change: &Change, made: Option<&Made>) -> Result<(Dropped, Renewed)> {
        let before = self.indexes.clone();
        let dropped = self.apply_change(change, made)?;
        let held = |name: &String, index: &Arc<dyn Index>| {
            before.get(name).is_some_and(|old| std::ptr::addr_eq(Arc::as_ptr(old), Arc::as_ptr(index)))
        };
        let renewed = self.indexes.iter().filter(|(name, index)| !held(name, index) && index.logs_structure());
        Ok((dropped, renewed.map(|(name, index)| (name.clone(), Arc::clone(index))).collect()))
    }

    /// Links each of `renewed` to the log, its first run its whole
    /// structure, as its transaction's definitions are published.
    ///
    /// # Errors
    ///
    /// As `link_index`, the first; the others are linked still.
    pub(in crate::db) fn link_renewed(&self, renewed: &Renewed) -> Result<()> {
        let mut failed = None;
        for (name, index) in renewed {
            if let Err(e) = self.link_index(name, &**index, true) {
                failed = failed.or(Some(e));
            }
        }
        failed.map_or(Ok(()), Err)
    }

    /// Of a database following a log, has each of `renewed`, made as its
    /// definition is replayed, follow and hold a run begun until the
    /// primary's run of its whole comes.
    pub(in crate::db) fn follow_renewed(&self, renewed: &Renewed) {
        if !self.holding() {
            return;
        }
        for (_, index) in renewed {
            index.follow(true);
            index.begin_run();
        }
    }
}
