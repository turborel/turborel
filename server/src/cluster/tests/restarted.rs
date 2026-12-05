//! A page node started again naming fewer ranges (RULES.md D3602, D3603,
//! D3744): a range it no longer names is let go, its log and pages kept,
//! and a range CLUSTER.DROP_RANGES names as it starts is dropped.

use std::path::Path;

use turborel_test_support::Scratch;
use turborel_test_support::database::rows;

use super::nodes::{compute, page_node_dropping, page_node_of};
use super::{addresses, eventually, listening_at, log_node, node_ports};

/// Every object under `dir`, at any depth, whose path has `part`. A
/// directory target keeps the directories an object was put in, so only
/// files count.
fn named(dir: &Path, part: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    entries
        .flatten()
        .flat_map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                return named(&path, part);
            }
            path.to_string_lossy().contains(part).then(|| path.display().to_string()).into_iter().collect()
        })
        .collect()
}

/// Whether some object under `dir`, at any depth, has `part` in its path.
pub(super) fn named_under(dir: &Path, part: &str) -> bool {
    !named(dir, part).is_empty()
}

/// Verifies: [EXTENSION] RULES.md D3602, D3603, D3744. A page node
/// keeping ranges 1 and 2, range 2 written, started again with
/// CLUSTER.RANGES naming range 1 alone lets range 2 go: every log node
/// still holds its group and the store its pages, so a later start naming
/// it again takes it on with every row. Started again with
/// CLUSTER.DROP_RANGES naming range 2, it drops it as it starts, its group
/// gone from every log node and its pages from the store, with no other
/// step.
#[test]
fn a_page_node_started_again_lets_go_a_range_it_no_longer_names_and_drops_one_named_dropped() {
    let scratch = Scratch::new("ranges_restarted");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let ports = node_ports(4);
    let log_nodes = addresses(&ports[..3]);
    let logs: Vec<_> = (1..=3).map(|me| log_node(&scratch, &runtime, (me, &log_nodes))).collect();
    let listen = listening_at(&format!("127.0.0.1:{}", ports[3]));
    let held = |range: u64, held: bool| logs.iter().all(|(node, _)| node.groups().contains(&range) == held);
    let start =
        |ranges: &[u64], dropped: &str| page_node_dropping(&scratch, runtime.handle(), (&listen, &log_nodes), (ranges, None), dropped);

    let (first, _first_db) = start(&[1, 2], "");
    assert!(eventually(|| first.replayed(2).is_some()), "range 2 is opened: {:?}", first.failure(2));
    let (two, two_db) = compute(2, &log_nodes, &listen);
    two_db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    let s = two_db.session("APP");
    s.run("INSERT INTO T VALUES (1), (2)").unwrap();
    s.commit().unwrap();
    two.stop();
    drop(two_db.close());
    first.stop();
    drop(first);

    let (fewer, _fewer_db) = start(&[1], "");
    assert!(eventually(|| fewer.replayed(1).is_some()), "range 1 is opened");
    assert_eq!(fewer.replayed(2), None, "range 2 is let go");
    assert!(held(2, true), "its group is kept");
    assert!(named_under(&scratch.path("store"), "range2"), "its pages are kept");
    fewer.stop();
    drop(fewer);

    let (again, _again_db) = page_node_of(&scratch, runtime.handle(), (&listen, &log_nodes), (&[1, 2], None));
    let count = || again.database(2).and_then(|db| rows(&db.session("APP"), "SELECT COUNT(*) FROM T").ok());
    assert!(eventually(|| count() == Some(vec!["2".to_owned()])), "named again, range 2 holds every row");
    again.stop();
    drop(again);

    let (pages, _db) = start(&[1], "2");
    assert!(eventually(|| held(2, false)), "range 2's group is dropped as the node starts");
    assert!(
        eventually(|| !named_under(&scratch.path("store"), "range2")),
        "and its pages: {:?}",
        named(&scratch.path("store"), "range2")
    );
    assert!(pages.replayed(1).is_some() || eventually(|| pages.replayed(1).is_some()), "range 1 is kept");
    pages.stop();
    for (node, _) in &logs {
        node.stop();
    }
}
