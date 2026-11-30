//! The wait, before a run of real databases is compared, for a primary
//! whose reads are confirmed (RULES.md D1417).

use super::super::ground::SYNC_GRACE;
use super::{Replicas, Violation};

impl Replicas {
    /// Moves the group on until one replica alone serves as primary and its
    /// lease confirms its reads now (RULES.md D1417), as a client reads
    /// again once a read its primary's lease does not confirm is refused.
    /// A lease may have lapsed as the run ends, and the moments after renew
    /// it. It waits no longer than a sync is waited for (`SYNC_GRACE`), so
    /// a group that never settles is refused its read as before.
    ///
    /// # Errors
    ///
    /// The first violation found as the group moves on.
    pub(super) fn settle_reads(&mut self) -> Result<(), Violation> {
        loop {
            let serving: Vec<_> = (0..self.replicas()).filter_map(|i| self.runner.driver(i)).filter(|d| d.serving().is_some()).collect();
            let settled = matches!(serving.as_slice(), [only] if only.confirms_reads());
            let late = {
                let world = self.runner.world();
                world.now() > world.end() + SYNC_GRACE
            };
            if settled || late {
                return Ok(());
            }
            self.moments(1)?;
        }
    }
}
