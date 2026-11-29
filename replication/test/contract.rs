//! The contract tests of replication's extension points (R-SAFE-3), run
//! against each implementation. They are VR, and the simulator's transport.

use std::sync::Arc;

use turborel_replication::ReplicaId;
use turborel_test_support::replication::Make;
use turborel_test_support::replication::contract::{check_consensus, check_transport};
use turborel_test_support::replication::sim::Link;

use crate::common::{ids, make_vr};

/// Verifies: [DESIGN] RULES.md D57, R-SAFE-3. VR keeps the `Consensus`
/// contract. A new group of one serves. Appends are given the next
/// positions and persisted, and committed once durable, never going back.
/// Frames malformed or from no member are refused, changing nothing. It is
/// deterministic.
#[test]
fn vr_keeps_the_consensus_contract() {
    let make: Make = Arc::new(make_vr);
    check_consensus(&make);
}

/// Verifies: [DESIGN] RULES.md D57, R-SAFE-3. The simulator's link keeps the
/// `Transport` contract. It gives its members in order and takes a send to
/// each. A send to no member is refused (SQLCODE -910).
#[test]
fn the_simulators_link_keeps_the_transport_contract() {
    let link = Link::new(&ids(3));
    check_transport(&link, ReplicaId(9));
    assert_eq!(link.take().len(), 3);
}
