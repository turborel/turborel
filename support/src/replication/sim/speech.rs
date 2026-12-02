//! \[DESIGN\] What the simulated replicas' links speak (RULES.md D1680,
//! D1681, D1682). A plan may have its last few replicas speak none of the
//! capabilities, as members of a build without them, and the rest every
//! one this build has. Each link speaks what both its ends offer, as the
//! server's hellos agree it. A frame the link does not speak is withheld,
//! as the server's transport withholds it, and counted as a stray, since
//! the consensus told what each link speaks never sends one.

use turborel_replication::{Capabilities, ReplicaId};

use super::Plan;

/// What the replicas of a run offer.
#[derive(Debug, Clone, Copy)]
pub struct Speech {
    /// Replicas in the run, the spares counted.
    pub total: u32,
    /// The last of them that speak none.
    pub plain: u32,
}

impl Speech {
    /// What the replicas of `plan` offer.
    pub fn of(plan: &Plan) -> Speech {
        Speech { total: plan.replicas.saturating_add(plan.spares), plain: plan.plain }
    }

    /// What replica `id` offers.
    pub fn offers(self, id: ReplicaId) -> Capabilities {
        if id.0 > self.total.saturating_sub(self.plain) { Capabilities::NONE } else { Capabilities::built() }
    }

    /// What the link between `a` and `b` speaks.
    pub fn between(self, a: ReplicaId, b: ReplicaId) -> Capabilities {
        self.offers(a).both(self.offers(b))
    }
}

// Unit tests of what the links speak (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D1680. Of five replicas, the last two
    /// plain, the first three offer every capability and the last two none,
    /// and a link speaks only what both its ends offer.
    #[test]
    fn a_link_speaks_what_both_ends_offer() {
        let speech = Speech { total: 5, plain: 2 };
        assert_eq!(speech.offers(ReplicaId(3)), Capabilities::built());
        assert_eq!(speech.offers(ReplicaId(4)), Capabilities::NONE);
        assert_eq!(speech.between(ReplicaId(1), ReplicaId(2)), Capabilities::built());
        assert_eq!(speech.between(ReplicaId(1), ReplicaId(5)), Capabilities::NONE);
        assert_eq!(speech.between(ReplicaId(5), ReplicaId(1)), Capabilities::NONE);
        assert_eq!(Speech { total: 3, plain: 0 }.offers(ReplicaId(3)), Capabilities::built());
    }
}
