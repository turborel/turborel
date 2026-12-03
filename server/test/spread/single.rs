//! A node of one thread spreads its parts over the members of its
//! replica group (RULES.md D1511, D1518). Its own thread takes a share of
//! a part's morsels and the members take the rest, so a part read on one
//! thread here and spread over the other two gives the rows it gives read
//! alone. With no member asked, the same node reads the part serially.

use super::group::Group;
use super::{QUERIES, analyzed, made, ordered, reader, shown, spread};
use crate::replication::eventually;

/// A session of user Y on `db` reading on one thread here, in parts of
/// few morsels, spread over at most `members` other members.
fn single(db: &turborel::db::Database, members: usize) -> turborel::db::Session {
    let s = reader(db, "Y", members);
    s.run("SET EXECUTOR.DEGREE = 1").unwrap();
    s
}

/// Verifies: [EXTENSION] RULES.md D1511, D1518. A part of a scan under a
/// sort and of an index's range, read on a node of one thread, is planned
/// serial with no member asked and spread with two, on the primary and on
/// a backup. Spread, EXPLAIN shows its one thread here and the members it
/// spreads over, EXPLAIN ANALYZE that members gave morsels, and it gives
/// the rows read serially.
#[test]
fn a_node_of_one_thread_spreads_its_parts_over_its_members() {
    let group = Group::new("spread-single", 3);
    made(&group);
    let primary = group.primary();
    for at in [primary, (primary + 1) % 3] {
        let db = &group.nodes[at].db;
        let (alone, spread_out) = (single(db, 0), single(db, 2));
        for sql in [QUERIES[1], QUERIES[4]] {
            let serial = shown(&alone, &format!("EXPLAIN {sql}")).unwrap();
            assert!(!serial.contains("Parallel"), "node {at} reads {sql} on its one thread alone:\n{serial}");
            let expected = ordered(&alone, sql);
            assert!(eventually(|| spread(&spread_out, sql)), "node {at} spreads {sql}:\n{}", analyzed(&spread_out, sql));
            let plan = shown(&spread_out, &format!("EXPLAIN {sql}")).unwrap();
            assert!(plan.contains("degree=1,") && plan.contains("spread over up to 2 members"), "node {at}: {sql}:\n{plan}");
            assert_eq!(ordered(&spread_out, sql), expected, "node {at}: {sql}");
            drop((alone.rollback(), spread_out.rollback()));
        }
    }
    group.stop_all();
}
