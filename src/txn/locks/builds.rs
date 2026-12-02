//! \[DESIGN\] The lock waits counted, and the index builds under way
//! (`Database::create_index`), which checkpoints wait for.

use super::super::Transactions;
use crate::error::Result;
use crate::sync::{lock, lock_builtin};

/// The lock waits, and the index builds under way (`Database::create_index`),
/// which checkpoints wait for.
impl Transactions {
    /// How many transactions wait for others now.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the graph's lock is poisoned.
    pub(crate) fn waiting(&self) -> Result<usize> {
        Ok(lock(&self.waits_for)?.len())
    }

    /// Counts an index build under way, until `end_build`.
    pub(crate) fn begin_build(&self) {
        let mut builds = lock_builtin(&self.builds);
        *builds = builds.saturating_add(1);
    }

    /// An index build counted by `begin_build` ended.
    pub(crate) fn end_build(&self) {
        let mut builds = lock_builtin(&self.builds);
        *builds = builds.saturating_sub(1);
        self.built.notify_all();
    }

    /// Whether an index build is under way.
    pub(crate) fn building(&self) -> bool {
        *lock_builtin(&self.builds) > 0
    }

    /// Waits until no index build is under way.
    pub(crate) fn wait_for_builds(&self) {
        let mut builds = lock_builtin(&self.builds);
        while *builds > 0 {
            builds = self.built.wait(builds).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}
