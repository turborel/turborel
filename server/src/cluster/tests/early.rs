//! A peer's link that comes before its group is created, forced in that
//! order (RULES.md R-TEST-1).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use turborel::diagnostics::{Diagnostics, Event, ReplicaChange};
use turborel_replication::ReplicaId;
use turborel_test_support::Scratch;

use super::{addresses, eventually, log_node, log_node_telling, node_ports};
use crate::cluster::client::LogClient;

/// Counts the links refused as being for a group held by no member here.
struct Refusals(Arc<AtomicUsize>);

impl Diagnostics for Refusals {
    fn event(&self, event: &Event) {
        if let Event::Replica { change: ReplicaChange::ConnectionRefused { why, .. } } = event
            && why.contains("member of no group")
        {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Verifies: [EXTENSION] RULES.md D3103. Log node 1 alone is asked to
/// create range 1, so its links to nodes 2 and 3 come before either holds
/// the group, whatever the timing. Each refuses the link, tells it once
/// though the link is tried again every few ticks, and makes no group of
/// it. Once 2 and 3 are asked, the group commits a writer's claim. It is
/// so with two I/O threads and with sixteen.
#[test]
fn a_link_before_its_group_is_created_is_refused_once_and_the_group_commits_once_created() {
    for io in [2_usize, 16_usize] {
        early_link(io);
    }
}

/// The test of the module on `io` I/O threads.
fn early_link(io: usize) {
    let scratch = Scratch::new(&format!("early_link_{io}"));
    let runtime = crate::runtime::runtime(Some(io)).unwrap();
    let nodes = addresses(&node_ports(3));
    let refused = Arc::new(AtomicUsize::new(0));
    let first = log_node(&scratch, &runtime, (1, &nodes));
    let second = log_node_telling(&scratch, &runtime, (2, &nodes), Some(Box::new(Refusals(Arc::clone(&refused)))));
    let third = log_node(&scratch, &runtime, (3, &nodes));
    let tick = Duration::from_millis(20);
    let only = |wanted: &[u32]| -> BTreeMap<ReplicaId, String> {
        nodes.iter().filter(|(id, _)| wanted.contains(&id.0)).map(|(id, address)| (*id, address.clone())).collect()
    };
    let alone = LogClient::new(1, &only(&[1]), None, (Duration::from_secs(3), tick));
    assert!(alone.create().unwrap(), "log node 1 makes the group");
    assert!(eventually(|| refused.load(Ordering::Relaxed) > 0), "log node 2 refuses log node 1's link");
    // Node 1 links again every few ticks; a second of it is many tries.
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(refused.load(Ordering::Relaxed), 1, "the refusal is told once");
    assert!(second.0.groups().is_empty() && third.0.groups().is_empty(), "a link makes no group");

    let rest = LogClient::new(1, &only(&[2, 3]), None, (Duration::from_secs(3), tick));
    assert!(rest.create().unwrap(), "log nodes 2 and 3 make the group");
    let client = LogClient::new(1, &nodes, None, (Duration::from_secs(10), tick));
    let epoch = client.claim(7, ("c1:7400", "")).unwrap();
    let (view, positions) = client.append((epoch, 7), &[b"after".to_vec()]).unwrap();
    client.sync(positions[0], view).unwrap();
    for (node, _) in [first, second, third] {
        node.stop();
    }
}
