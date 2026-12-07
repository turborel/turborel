//! A sync a group cannot commit, answered within its bound and never
//! taken as committed (RULES.md R-TEST-1).

use std::time::{Duration, Instant};

use turborel_replication::Lsn;
use turborel_replication::service::{Answer, Request};
use turborel_test_support::Scratch;

use super::{addresses, eventually, log_node, node_ports};
use crate::cluster::client::LogClient;

/// Verifies: [EXTENSION] RULES.md D3102. With two of three log nodes
/// stopped the group cannot commit. A sync asked of the primary is held a
/// while at most and answered with the log as it is, short of the record,
/// and the writer, its wait spent, holds the record in doubt rather than
/// committed. Once the two start again every record synced before is in
/// the log, in order, and the writer commits again.
#[test]
fn a_sync_a_group_cannot_commit_is_answered_short_and_never_taken_as_committed() {
    let scratch = Scratch::new("bounded_sync");
    // Two I/O threads on purpose, for every node: a race between links
    // and the work of a node shows here first, as a link that opened a
    // group before its creation did (RULES.md D3103).
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let nodes = addresses(&node_ports(3));
    let mut running: Vec<_> = (1..=3_u32).map(|me| Some(log_node(&scratch, &runtime, (me, &nodes)))).collect();
    let wait = Duration::from_secs(3);
    let client = LogClient::new(1, &nodes, None, (wait, Duration::from_millis(20)));
    assert!(eventually(|| client.create().unwrap_or(false)), "the group is made");
    let epoch = client.claim(7, ("c1:7400", "")).unwrap();
    let acked: Vec<Vec<u8>> = (0_u8..5).map(|n| vec![n; 64]).collect();
    let (view, positions) = client.append((epoch, 7), &acked).unwrap();
    client.sync(*positions.last().unwrap(), view).unwrap();

    let serving = |n: &usize| running[*n].as_ref().is_some_and(|(node, _)| node.status(1).is_some_and(|s| s.serving));
    let primary = (0..3_usize).find(serving).unwrap();
    for n in (0..3_usize).filter(|n| *n != primary) {
        let (node, _) = running[n].take().unwrap();
        node.stop();
    }
    let (then, at) = client.append((epoch, 7), &[b"in doubt".to_vec()]).unwrap();
    let began = Instant::now();
    let answer = client.ask(&Request::Sync { group: 1, through: at[0], view: then }, false);
    assert!(began.elapsed() < wait, "the member answers within its bound: {:?}", began.elapsed());
    let Ok(Answer::Synced(committed)) = answer else { panic!("a sync answered: {answer:?}") };
    assert!(committed < at[0], "answered short, through {committed:?}");
    let syncing = Instant::now();
    let doubt = client.sync(at[0], then).unwrap_err();
    assert!(syncing.elapsed() < wait.saturating_mul(3), "the writer gives up within its wait: {:?}", syncing.elapsed());
    assert!(doubt.msg.contains("in doubt"), "{doubt}");

    for (me, slot) in (1_u32..).zip(running.iter_mut()) {
        if slot.is_none() {
            *slot = Some(log_node(&scratch, &runtime, (me, &nodes)));
        }
    }
    let after = vec![b"after".to_vec()];
    let commits = || client.claim(8, ("c1:7400", "")).and_then(|e| client.append((e, 8), &after)).and_then(|(v, p)| client.sync(p[0], v));
    assert!(eventually(|| commits().is_ok()), "the healed group commits again");
    let (_, read) = client.read(Lsn(0), 1 << 20).unwrap();
    let held: Vec<Vec<u8>> = read.into_iter().map(|(_, r)| r).collect();
    assert_eq!(held.get(..acked.len()), Some(&acked[..]), "every record synced is kept, in order");
    assert!(held.ends_with(&after), "the commit after the heal is kept");
    for (node, _) in running.iter().flatten() {
        node.stop();
    }
}
