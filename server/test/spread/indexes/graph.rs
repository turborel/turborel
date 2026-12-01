//! The adjacency index's parts spread, cut at its keys (RULES.md D1576,
//! D1508), as every method's are compared (`indexes.rs`). A label and a
//! reachability index are read by graph queries alone, never by a scan a
//! part holds, so their cuts are their unit tests'.

use super::{Case, compared};

/// Verifies: [DESIGN] RULES.md D1576, D1508. Reads of an adjacency index
/// by a source, each filtered further or grouped, give the same rows read
/// on one node and spread over two members, on the primary and on a
/// backup, and EXPLAIN shows the index cut by its keys. Each source has
/// 2,000 edges, so its keys span leaves enough for more morsels than the
/// asking node's threads on every member's copy of the tree.
#[test]
fn an_adjacency_index_spreads_cut_at_its_keys() {
    let filled = (0..40_000_usize)
        .step_by(500)
        .map(|first| {
            let values: Vec<String> =
                (first..first + 500).map(|k| format!("({k}, {}, {}, {})", k % 20, (k * 13) % 97, (k * 31) % 1_000)).collect();
            format!("INSERT INTO E VALUES {}", values.join(", "))
        })
        .chain(["CREATE INDEX E_ADJ ON E (SRC, DST, AMOUNT) USING adjacency WITH (ADJACENCY.INCLUDE = 1)".to_owned()])
        .collect();
    compared(&Case {
        name: "spread-adjacency",
        tables: "CREATE SCHEMA AUTHORIZATION Y CREATE TABLE E (ID INTEGER NOT NULL, SRC INTEGER NOT NULL, DST INTEGER NOT NULL, AMOUNT INTEGER NOT NULL)",
        filled,
        counted: "SELECT COUNT(*), SUM(AMOUNT) FROM E",
        queries: &[
            "SELECT ID, AMOUNT FROM E WHERE SRC = 3 AND AMOUNT > 400",
            "SELECT DST, COUNT(*) FROM E WHERE SRC = 2 AND ID > 3000 GROUP BY DST",
            "SELECT ID FROM E WHERE SRC = 7 AND ID > 1000",
        ],
        cut: "cut by keys of E_ADJ",
    });
}
