//! A restore's claims of its range met by a view change between their
//! append and their sync, or failing in doubt throughout (RULES.md D4311).

use std::time::Duration;

use super::super::super::client::claim_held::{self, Kind};
use super::{Cluster, ComputeNode, Database, JOINING, as_held, committed, held, owned, reaches, restore, state_of, within};

/// How long a test waits for a restore's claim to be held.
const HELD_WITHIN: Duration = Duration::from_secs(60);

/// A cluster of range `range` whose writer committed 1, made the restore
/// point P, then committed 2, each reaching the page node.
fn written(name: &str, range: u64) -> (Cluster, (ComputeNode, Database)) {
    let c = Cluster::new(name, range);
    let one = c.writer();
    committed(&one.1, true, &[1]);
    reaches(&c, &[1], "1");
    one.1.create_restore_point("P").unwrap();
    committed(&one.1, false, &[2]);
    reaches(&c, &[1, 2], "2");
    (c, one)
}

/// The restore of `range` as of P, its claim of kind `kind` held between
/// its append and its sync while the log node serving the range as its
/// primary is stopped and another serves, so the view that took the claim
/// ends. The restore must still be made, and the writer then holds the
/// range as of P and writes on.
fn restored_through_a_view_change(name: &str, range: u64, kind: Kind) {
    let (c, one) = written(name, range);
    let (reached, go) = claim_held::hold(range, kind);
    let done = std::thread::scope(|scope| {
        let restoring = scope.spawn(|| restore(&one.1, range, "RESTORE POINT P"));
        reached.recv_timeout(HELD_WITHIN).unwrap_or_else(|_| panic!("{kind:?}: the claim is held: {}", c.told()));
        let serves = |n: usize| c.logs[n].0.status(range).is_some_and(|s| s.serving);
        let primary = (0..c.logs.len()).find(|n| serves(*n)).unwrap_or_else(|| panic!("{kind:?}: a primary serves: {}", c.told()));
        c.logs[primary].0.stop();
        let other = within(JOINING, || (0..c.logs.len()).any(|n| n != primary && serves(n)));
        assert!(other, "{kind:?}: another log node serves the range: {}", c.told());
        drop(go);
        restoring.join().unwrap()
    });
    done.unwrap_or_else(|e| panic!("{kind:?}: restored though its claim's view ended: {e}, {}", c.told()));
    assert!(within(JOINING, || held(&one.1) == Some(as_held(&[1]))), "{kind:?}: the writer holds the range as of P: {:?}", held(&one.1));
    committed(&one.1, false, &[3]);
    reaches(&c, &[1, 3], &format!("{kind:?}: written on"));
    c.stop();
}

/// Verifies: [EXTENSION] RULES.md D4311. The compute node's fence, held
/// between its append and its sync while the view that took it ends, is
/// in doubt, asked again and taken, and the restore is made.
#[test]
fn a_fence_whose_view_ended_is_asked_again() {
    restored_through_a_view_change("ranges_restore_fence_view", 94, Kind::Fence);
}

/// Verifies: [EXTENSION] RULES.md D4311. The page node's claim by the
/// order, held between its append and its sync while the view that took
/// it ends, is in doubt, asked again and taken, and the restore is made.
#[test]
fn a_claim_by_the_order_whose_view_ended_is_asked_again() {
    restored_through_a_view_change("ranges_restore_order_view", 95, Kind::Ordered);
}

/// Verifies: [EXTENSION] RULES.md D4311, D3750. A restore whose claim by
/// the order fails in doubt for as long as the page node waits for the log
/// nodes, and then one whose fence fails so for the compute node's
/// patience, is refused, the range unchanged. The writer holds it as it
/// was, it is not RESTORING, and the writer writes on.
#[test]
fn a_claim_failing_throughout_refuses_the_restore_with_the_range_unchanged() {
    let range = 96;
    let (c, one) = written("ranges_restore_claims_fail", range);
    let mut expected = vec![1, 2];
    for (kind, value) in [(Kind::Ordered, 4), (Kind::Fence, 5)] {
        claim_held::fail(range, kind);
        let refused = restore(&one.1, range, "RESTORE POINT P");
        claim_held::clear(range, kind);
        assert!(refused.is_err(), "{kind:?}: refused");
        owned(&c.page_db);
        assert_ne!(state_of(&c.page_db, range), "RESTORING", "{kind:?}: no restore was decided");
        assert!(within(JOINING, || held(&one.1) == Some(as_held(&expected))), "{kind:?}: unchanged: {:?}", held(&one.1));
        let wrote = within(JOINING, || {
            let s = one.1.session("APP");
            s.run(&format!("INSERT INTO T VALUES ({value})")).is_ok() && s.commit().is_ok()
        });
        assert!(wrote, "{kind:?}: the writer writes on");
        expected.push(value);
        reaches(&c, &expected, &format!("{kind:?}: written on"));
    }
    c.stop();
}
