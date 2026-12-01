//! The hash index's parts spread, cut by its keys' hashes reversed and
//! their rows (RULES.md D1508, D1572), as every method's are compared
//! (`indexes.rs`).

use super::{Case, compared};

/// The rows of the table.
const ROWS: usize = 3_000;

/// Verifies: [EXTENSION] RULES.md D1508, D1572. Equalities of a hash
/// index, filtered further and under a grouping, give the same rows read
/// on one node and spread over two members, on the primary and on a
/// backup, and EXPLAIN shows the index cut by its hashes.
#[test]
fn a_hash_index_spreads_cut_by_its_hashes() {
    let filled = (0..ROWS)
        .step_by(500)
        .map(|first| {
            let values: Vec<String> = (first..first + 500).map(|k| format!("({k}, {}, {})", k % 5, (k * 7) % 101)).collect();
            format!("INSERT INTO H VALUES {}", values.join(", "))
        })
        .chain(["CREATE INDEX HG ON H (G) USING hash".to_owned()])
        .collect();
    compared(&Case {
        name: "spread-hash",
        tables: "CREATE SCHEMA AUTHORIZATION Y CREATE TABLE H (K INTEGER NOT NULL PRIMARY KEY, G INTEGER, V INTEGER)",
        filled,
        counted: "SELECT COUNT(*), SUM(V) FROM H",
        queries: &[
            "SELECT K, V FROM H WHERE G = 4 AND MOD(K, 7) = 0",
            "SELECT G, COUNT(*), SUM(V) FROM H WHERE G = 2 AND MOD(V, 5) = 1 GROUP BY G",
        ],
        cut: "cut by hashes of HG",
    });
}
