//! \[DESIGN\] What a snapshot is made ready with as it is published, and
//! the counts of its indexes' searches (INDEX_STATISTICS, RULES.md D522),
//! one map from name to counts kept in step with its indexes, so a search
//! finds its index's counts by the one lookup that finds the index, and
//! takes no lock.

use std::sync::Arc;

use super::State;
use crate::error::Result;
use crate::clock::Clock;
use crate::index::Uses;

impl State {
    /// Readies it to be published. What spills is encrypted while anything
    /// is (RULES.md D48), and whether it is is kept for the slow
    /// statements' report (`db/slow.rs`). Its indexes' counts are kept as
    /// `keep_index_uses` says.
    ///
    /// # Errors
    ///
    /// As `State::spill_encodings`.
    pub(crate) fn published(&mut self) -> Result<()> {
        self.work.set_encodings(self.spill_encodings()?);
        self.keep_index_uses();
        Ok(())
    }

    /// Each index it has, and only those, has its counts, and those of an
    /// index an earlier snapshot had are kept.
    pub(crate) fn keep_index_uses(&mut self) {
        let indexes = &self.indexes;
        self.index_uses.retain(|name, _| indexes.contains_key(name));
        // [EXTENSION] An index's counts begin as it is first kept, by the
        // database's clock (RULES.md D2550).
        let mut now = None;
        for name in indexes.keys() {
            if !self.index_uses.contains_key(name) {
                let at = *now.get_or_insert_with(|| self.clock.now());
                self.index_uses.insert(name.clone(), Arc::new(Uses::begun(at)));
            }
        }
    }

    /// The counts of the searches of the index named `name`, if it has it.
    pub(crate) fn uses_of(&self, name: &str) -> Option<Arc<Uses>> {
        self.index_uses.get(name).cloned()
    }
}
