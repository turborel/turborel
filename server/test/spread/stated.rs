//! A node counts each member of its replica group by the threads the
//! member stated as its link opened (RULES.md D1518). A node of one thread
//! spreading to members of four threads each, EXECUTOR.SPREAD_WORKERS at
//! 0, asks each for its four, and its morsels are dealt by every node's
//! share of all the threads, so the members take eight of every nine
//! where, counted as one thread each, they would take two of every three.

use super::group::Group;
use super::{QUERIES, analyzed, made, ordered};
use crate::replication::eventually;
use turborel::value::{Decimal, Value};

/// The morsels members gave of the part EXPLAIN ANALYZE `shown` shows,
/// 0 if it notes none.
fn given(shown: &str) -> usize {
    shown
        .split("morsels on members=")
        .nth(1)
        .map_or(0, |t| t.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap_or(0))
}

/// Verifies: [EXTENSION] RULES.md D1514, D1518. Members of four threads,
/// started again so their links open stating them, take more of a part's
/// morsels from a primary of one thread than members of one thread each
/// would. Of 47 morsels dealt in turns of one here and four on each
/// member they take 41, and counted as one each they would take 31. The
/// rows are those read alone.
#[test]
fn a_node_asks_each_member_for_the_threads_it_stated() {
    let mut group = Group::new("spread-stated", 3);
    made(&group);
    let primary = group.primary();
    let four = [("EXECUTOR.WORKERS", Value::Exact(Decimal::new(4, 0)))];
    for member in (0..3).filter(|&m| m != primary) {
        group.stop(member);
        group.restart_with(member, &four);
    }
    let count = super::ROWS.to_string();
    for node in &group.nodes {
        assert!(super::caught_up(&node.db, "SELECT COUNT(*) FROM R", &count), "every member holds R again");
    }
    let db = &group.nodes[primary].db;
    let (alone, spread_out) = (super::reader(db, "Y", 0), super::reader(db, "Y", 2));
    for s in [&alone, &spread_out] {
        s.run("SET EXECUTOR.DEGREE = 1").unwrap();
        s.run("SET EXECUTOR.SPREAD_WORKERS = 0").unwrap();
    }
    let sql = QUERIES[1];
    let expected = ordered(&alone, sql);
    let mut last = String::new();
    let taken = eventually(|| {
        last = analyzed(&spread_out, sql);
        given(&last) > 36
    });
    assert!(taken, "the members of four threads take more than 36 of 47 morsels:\n{last}");
    assert_eq!(ordered(&spread_out, sql), expected, "{sql}");
    drop((alone.rollback(), spread_out.rollback()));
    group.stop_all();
}
