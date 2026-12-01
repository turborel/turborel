//! What the cases of an index walked whole by each part share (RULES.md
//! D1584). A table of vectors near twelve centres, an index made once its
//! rows are committed, and three reads, of the nearest, of the nearest
//! meeting a condition, and of those within a radius. Each member builds
//! its index on one thread of the rows the log gave it, so the members'
//! graphs are alike, which their stamps show before the reads. A walk is
//! priced at nothing, so a read that shares little of it spreads, as links
//! costing nothing make every part spread (`compared`).

use super::super::{ordered, reader, spread};
use super::{Case, Extra, compared_with};

/// The rows of the table.
const ROWS: u32 = 3_000;
/// The index whose stamps every member must hold alike.
const INDEX: &str = "TV";

/// The settings of the cases: each member builds on one thread and prices
/// a walk at nothing, and each session cuts the candidates a walk gives,
/// which its parts' degree is of, into morsels of two.
const fn extra(may_differ: bool) -> Extra<'static> {
    Extra {
        members: &[("EXECUTOR.DEGREE", 1)],
        weights: &[("PLANNER.INDEX_DESCENT_COST", 0.0_f64)],
        sessions: &["SET EXECUTOR.MORSEL_ROWS = 2"],
        stamped: Some(INDEX),
        may_differ,
    }
}

/// A vector of 8 dimensions of FLOAT32 of row `k`, near one of 12 centres.
fn dense(k: u32) -> String {
    let parts: Vec<String> = (0..8).map(|d| format!("{}", (k % 12) * 10 + (k * 7 + d * 3) % 9)).collect();
    format!("TO_VECTOR('[{}]', 8, 'FLOAT32')", parts.join(","))
}

/// The three reads, each giving its rows' keys and distances.
fn queries() -> Vec<String> {
    let near = dense(1_234);
    let distance = format!("VECTOR_DISTANCE(V, {near}, 'EUCLIDEAN')");
    vec![
        format!("SELECT K, {distance} FROM T ORDER BY {distance} FETCH APPROX FIRST 12 ROWS ONLY"),
        format!("SELECT K, C, {distance} FROM T WHERE C = 1 ORDER BY {distance} FETCH APPROX FIRST 12 ROWS ONLY"),
        format!("SELECT K, {distance} FROM T WHERE {distance} < 12 ORDER BY {distance} FETCH APPROX FIRST 12 ROWS ONLY"),
    ]
}

/// Compares the reads through the index `index` makes, as every method's
/// are compared, on a group named `name`. Then each backup's fingerprint
/// is made to differ, so each declines the parts the primary asks of it,
/// and the reads on the primary still give the rows read alone, none of
/// them given by a member. If `may_differ`, the members' graphs may not be
/// the primary's to begin with, and then they decline from the first.
pub(super) fn checked(name: &str, index: &str, may_differ: bool) {
    let filled = (0..ROWS)
        .step_by(250)
        .map(|first| {
            let values: Vec<String> = (first..first + 250).map(|k| format!("({k}, {}, {})", dense(k), k % 3)).collect();
            format!("INSERT INTO T VALUES {}", values.join(", "))
        })
        .chain([index.to_owned()])
        .collect();
    let queries = queries();
    let asked: Vec<&str> = queries.iter().map(String::as_str).collect();
    let case = Case {
        name,
        tables: "CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V VECTOR(8, FLOAT32), C INTEGER)",
        filled,
        counted: "SELECT COUNT(*), SUM(C) FROM T",
        queries: &asked,
        cut: "cut by rows after the whole walk of TV",
    };
    let extra = extra(may_differ);
    let group = compared_with(&case, &extra);
    let primary = group.primary();
    for (at, node) in group.nodes.iter().enumerate().filter(|(at, _)| *at != primary) {
        node.db.skew_index_fingerprint(INDEX, 1).unwrap();
        assert_ne!(node.db.index_stamp(INDEX).unwrap(), group.nodes[primary].db.index_stamp(INDEX).unwrap(), "{name}: member {at}");
    }
    let db = &group.nodes[primary].db;
    let (alone, spread_out) = (reader(db, "Y", 0), reader(db, "Y", 2));
    for set in extra.sessions {
        alone.run(set).unwrap();
        spread_out.run(set).unwrap();
    }
    for sql in &asked {
        let expected = ordered(&alone, sql);
        assert_eq!(ordered(&spread_out, sql), expected, "{name} declined: {sql}");
        assert!(!spread(&spread_out, sql), "{name}: no member of another graph gives a part of {sql}");
        drop((alone.rollback(), spread_out.rollback()));
    }
    group.stop_all();
}
