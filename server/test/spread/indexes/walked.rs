//! What the cases of an index walked whole by each part share (RULES.md
//! D1584). A table of vectors near twelve centres, an index made once its
//! rows are committed, and three reads, of the nearest, of the nearest
//! meeting a condition, and of those within a radius. Each member builds
//! its index on one thread of the rows the log gave it, so the members'
//! graphs are alike, which their stamps show before the reads. A walk is
//! priced at nothing, so a read that shares little of it spreads, as links
//! costing nothing make every part spread (`compared`). A case of vectors
//! of 128 dimensions, 512 bytes each, has them kept out of line, each
//! part measures its share's distances of the vectors it reads so, and a
//! read selecting the vectors gives them back from the members.

use super::super::{ordered, reader, spread};
use super::{Case, Extra, compared_with};

/// The rows of the table.
const ROWS: u32 = 3_000;
/// The index whose stamps every member must hold alike.
const INDEX: &str = "TV";

/// The settings of the cases: each member builds on one thread and prices
/// a walk at nothing, and each session cuts the candidates a walk gives,
/// which its parts' degree is of, into morsels of two.
const EXTRA: Extra<'static> = Extra {
    members: &[("EXECUTOR.DEGREE", 1)],
    weights: &[("PLANNER.INDEX_DESCENT_COST", 0.0_f64)],
    sessions: &["SET EXECUTOR.MORSEL_ROWS = 2"],
    stamped: Some(INDEX),
};

/// A vector of `dims` dimensions of FLOAT32 of row `k`, near one of 12
/// centres.
fn dense(k: u32, dims: u32) -> String {
    let parts: Vec<String> = (0..dims).map(|d| format!("{}", (k % 12) * 10 + (k * 7 + d * 3) % 9)).collect();
    format!("TO_VECTOR('[{}]', {dims}, 'FLOAT32')", parts.join(","))
}

/// The four reads of vectors of `dims` dimensions, each giving its rows'
/// keys and distances, the last their vectors too, which the index is
/// read for as for the others (RULES.md D94). The radius grows with the
/// root of the dimensions, as the distances do.
fn queries(dims: u32) -> Vec<String> {
    let near = dense(1_234, dims);
    let distance = format!("VECTOR_DISTANCE(V, {near}, 'EUCLIDEAN')");
    let radius = 12.0_f64 * (f64::from(dims) / 8.0_f64).sqrt();
    vec![
        format!("SELECT K, {distance} FROM T ORDER BY {distance} FETCH APPROX FIRST 12 ROWS ONLY"),
        format!("SELECT K, C, {distance} FROM T WHERE C = 1 ORDER BY {distance} FETCH APPROX FIRST 12 ROWS ONLY"),
        format!("SELECT K, {distance} FROM T WHERE {distance} < {radius} ORDER BY {distance} FETCH APPROX FIRST 12 ROWS ONLY"),
        format!("SELECT K, V, {distance} FROM T ORDER BY {distance} FETCH APPROX FIRST 12 ROWS ONLY"),
    ]
}

/// Compares the reads through the index `index` makes of vectors of
/// `dims` dimensions, as every method's are compared, on a group named
/// `name`. Then each backup's fingerprint
/// is made to differ, so each declines the parts the primary asks of it,
/// and the reads on the primary still give the rows read alone, none of
/// them given by a member.
pub(super) fn checked(name: &str, index: &str, dims: u32) {
    let filled = (0..ROWS)
        .step_by(250)
        .map(|first| {
            let values: Vec<String> = (first..first + 250).map(|k| format!("({k}, {}, {})", dense(k, dims), k % 3)).collect();
            format!("INSERT INTO T VALUES {}", values.join(", "))
        })
        .chain([index.to_owned()])
        .collect();
    let queries = queries(dims);
    let asked: Vec<&str> = queries.iter().map(String::as_str).collect();
    let tables =
        format!("CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V VECTOR({dims}, FLOAT32), C INTEGER)");
    let case = Case {
        name,
        tables: &tables,
        filled,
        counted: "SELECT COUNT(*), SUM(C) FROM T",
        queries: &asked,
        cut: "cut by rows after the whole walk of TV",
    };
    let group = compared_with(&case, &EXTRA);
    let primary = group.primary();
    for (at, node) in group.nodes.iter().enumerate().filter(|(at, _)| *at != primary) {
        node.db.skew_index_fingerprint(INDEX, 1).unwrap();
        assert_ne!(node.db.index_stamp(INDEX).unwrap(), group.nodes[primary].db.index_stamp(INDEX).unwrap(), "{name}: member {at}");
    }
    let db = &group.nodes[primary].db;
    let (alone, spread_out) = (reader(db, "Y", 0), reader(db, "Y", 2));
    for set in EXTRA.sessions {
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
