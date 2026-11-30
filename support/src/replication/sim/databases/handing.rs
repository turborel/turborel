//! \[TOOL\] Hand-overs of the primacy asked of a real primary's database
//! (`Database::hand_over`, RULES.md D1490), at random, while faults run.

use super::super::{Violation, serving_primary};
use super::Replicas;

impl Replicas {
    /// The primary's database, if one serves, is asked to hand its primacy
    /// to a member at random, as ALTER DATABASE REPLICATION PRIMARY TO
    /// asks (`Database::hand_over`). The member may be the primary, or behind, and is then refused.
    /// Begun, the primary has stopped serving as the statement returns,
    /// before the member can serve. The statement waits on the group,
    /// moments passing within it.
    pub(super) fn hand_over(&mut self) -> Result<(), Violation> {
        let Some((index, _)) = serving_primary(&self.runner) else { return Ok(()) };
        let (Some(db), Some(driver)) = (self.database(index), self.runner.driver(index)) else { return Ok(()) };
        let to = self.rng.index(self.replicas());
        let member = self.runner.world().id(to);
        if db.hand_over(member.0).is_ok() {
            self.runner.world().report().handed_over += 1;
            if driver.serving().is_some() {
                return Err(self.runner.world().fail(&format!("replica {} handed its primacy over but serves on", index + 1)));
            }
        }
        self.runner.world().check()
    }
}
