//! \[DESIGN\] The simulator's check of a replica leaving its group (RULES.md
//! D3331, D3333). A replica that learned an epoch which does not name it
//! must have told it was removed by the end of its driver's turn, and its
//! database then refuses statements, whether faults run or not.

use super::Ground;

impl Ground {
    /// \[DESIGN\] Checks that each replica of `carried`, whose driver carried
    /// out what its database was asked this moment, told it was removed if
    /// it learned an epoch that does not name it, and that its database then
    /// refuses statements, if the host can tell (RULES.md D3333). A replica
    /// learns it within a turn of its driver, whose database is retired in
    /// the same turn, so none is let pass, faults or not. One within a wait,
    /// or with no database yet, is checked at its next such turn.
    pub(super) fn check_leaving(&self, carried: &[usize]) {
        for &index in carried {
            let mut world = self.world();
            if world.leaving_untold(index) {
                let id = world.id(index);
                world.fail(&format!("replica {} learned an epoch without it but was not told it was removed", id.0));
                return;
            }
            if world.removal_unchecked(index) {
                drop(world);
                if self.host.lock().unwrap().refuses(index) == Some(false) {
                    let mut again = self.world();
                    let id = again.id(index);
                    again.fail(&format!("replica {} was told it was removed but its database serves statements", id.0));
                    return;
                }
            }
        }
    }
}
