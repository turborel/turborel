//! \[DESIGN\] What each member's link speaks, told the consensus (RULES.md
//! D1682). The transport agrees with each member, in its link's hello, the
//! capabilities both have (`Transport::capabilities`). The driver tells the
//! consensus each member's set as it steps its inputs, once at first and
//! again only as it changes, so a consensus asks no member for what it
//! cannot answer. A consensus made again is told afresh.

use std::collections::BTreeMap;

use super::Core;
use crate::{Capabilities, ReplicaId};

/// The set last told the consensus of each member.
#[derive(Debug, Default)]
pub(super) struct Spoken(BTreeMap<ReplicaId, Capabilities>);

impl Spoken {
    /// Notes that `member` speaks `capabilities`, and gives whether that is
    /// news to the consensus.
    fn news(&mut self, member: ReplicaId, capabilities: Capabilities) -> bool {
        self.0.insert(member, capabilities) != Some(capabilities)
    }
}

impl Core {
    /// Tells the consensus what each member's link speaks, where that is
    /// known and is news.
    pub(super) fn tell_spoken(&mut self) {
        for member in self.transport.members() {
            let Some(capabilities) = self.transport.capabilities(member) else { continue };
            if self.spoken.news(member, capabilities) {
                self.consensus.spoken(member, capabilities);
            }
        }
    }
}

// Unit tests of what is told (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::capabilities::ASKED_CHANGES;

    /// Verifies: [DESIGN] RULES.md D1682. A member's set is news the first
    /// time and as it changes, and not again while it stays, so the
    /// consensus is told once a change.
    #[test]
    fn a_members_set_is_told_once_a_change() {
        let mut spoken = Spoken::default();
        let (built, older) = (Capabilities::built(), Capabilities::built().without(ASKED_CHANGES));
        assert!(spoken.news(ReplicaId(2), built), "first");
        assert!(!spoken.news(ReplicaId(2), built), "unchanged");
        assert!(spoken.news(ReplicaId(3), built), "another member");
        assert!(spoken.news(ReplicaId(2), older), "changed");
        assert!(!spoken.news(ReplicaId(2), older));
    }
}
