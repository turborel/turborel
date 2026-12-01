//! The B-link index's parts spread, cut at its keys (RULES.md D297,
//! D1508), as every method's are compared (`indexes.rs`).

use super::{Case, compared};

/// The rows of the table.
const ROWS: usize = 3_000;

/// Verifies: [EXTENSION] RULES.md D297, D1508, D1570. An equality and a
/// range of a B-link index of two columns, filtered further and under a
/// grouping, give the same rows read on one node and spread over two
/// members, on the primary and on a backup, and EXPLAIN shows the index
/// cut by its keys.
#[test]
fn a_btree_index_spreads_cut_at_its_keys() {
    let filled = (0..ROWS)
        .step_by(500)
        .map(|first| {
            let values: Vec<String> = (first..first + 500).map(|k| format!("({k}, {}, {})", k % 13, (k * 7) % 101)).collect();
            format!("INSERT INTO B VALUES {}", values.join(", "))
        })
        .chain(["CREATE INDEX BGV ON B (G, V)".to_owned()])
        .collect();
    compared(&Case {
        name: "spread-btree",
        tables: "CREATE SCHEMA AUTHORIZATION Y CREATE TABLE B (K INTEGER NOT NULL PRIMARY KEY, G INTEGER, V INTEGER)",
        filled,
        counted: "SELECT COUNT(*), SUM(V) FROM B",
        queries: &[
            "SELECT K, V FROM B WHERE G = 4 AND MOD(K, 7) = 0",
            "SELECT G, COUNT(*) FROM B WHERE G BETWEEN 2 AND 3 AND MOD(V, 5) = 1 GROUP BY G",
        ],
        cut: "cut by keys of BGV",
    });
}
