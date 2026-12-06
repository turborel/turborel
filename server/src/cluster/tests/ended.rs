//! A view change between a writer's append and its sync, on three log
//! nodes in one process (RULES.md D3102).

use std::sync::Arc;
use std::time::Duration;

use turborel::db::Database;
use turborel::log::Log;
use turborel_replication::service::VIEW_ENDED;
use turborel_test_support::Scratch;

use super::super::logs::LogNode;
use super::{addresses, eventually, log_node, node_ports};
use crate::cluster::client::LogClient;
use crate::cluster::service_log::ServiceLog;

/// A log node started, or none once stopped.
type Running = Option<(LogNode, Database)>;

/// Whether `node` serves group 1 as its primary.
fn serving(node: &Running) -> bool {
    node.as_ref().is_some_and(|(node, _)| node.status(1).is_some_and(|s| s.serving))
}

/// Verifies: [EXTENSION] RULES.md D3102. A writer appends a record in the
/// group's first view, which the group commits. Its primary is then
/// stopped, and another serves in a later view before the writer asks for
/// the record's sync. That primary refuses a sync naming the first view,
/// as the record at the position might be another's. The writer then
/// settles it from the log: fenced by its claim taken again and read
/// through it, the record stands at its position, so the sync is done and
/// not in doubt. The log reads it back there, and the writer goes on.
#[test]
fn a_record_kept_through_a_view_change_is_synced_after_it() {
    let scratch = Scratch::new("ended_view");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let nodes = addresses(&node_ports(3));
    let mut running: Vec<Running> = (1..=3_u32).map(|me| Some(log_node(&scratch, &runtime, (me, &nodes)))).collect();
    let client = Arc::new(LogClient::new(1, &nodes, None, (Duration::from_secs(10), Duration::from_millis(20))));
    assert!(eventually(|| client.create().unwrap_or(false)), "the group is made");
    let log = ServiceLog::new(Arc::clone(&client));
    let claimed = log.claim(7, ("c1:7400", "")).unwrap();
    let at = log.append(b"the commit record").unwrap();

    let primary = running.iter().position(serving).unwrap();
    let committed = |n: usize| running[n].as_ref().is_some_and(|(node, _)| node.status(1).is_some_and(|s| s.committed >= at));
    assert!(eventually(|| committed(primary)), "the group commits the record");
    let (stopped, _) = running[primary].take().unwrap();
    stopped.stop();
    assert!(eventually(|| running.iter().any(serving)), "another serves");
    let refused = client.sync(at, 0).unwrap_err();
    assert!(refused.msg.contains(VIEW_ENDED), "the first view ended: {refused}");

    // The group is known committed past the record, which the log keeps
    // all the same until it is known its.
    assert!(log.committed() >= at);
    log.sync(at).unwrap();
    assert!(log.epoch() > claimed, "fenced by a claim taken again");
    let read: Vec<_> = log.read_from(at).map(Result::unwrap).collect();
    assert_eq!(read.first(), Some(&(at, b"the commit record".to_vec())), "it stands at its position");
    let later = log.append(b"a later commit record").unwrap();
    log.sync(later).unwrap();
    for (node, _) in running.iter().flatten() {
        node.stop();
    }
}
