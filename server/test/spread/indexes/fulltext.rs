//! The full-text index's parts spread, cut by row (RULES.md D1577,
//! D1578), as every method's are compared (`indexes.rs`).

use super::{Case, compared};

/// The rows of the table.
const ROWS: usize = 3_000;

/// The words a text is made of.
const WORDS: [&str; 6] = ["amber", "birch", "cedar", "delta", "ember", "fjord"];

/// Verifies: [EXTENSION] RULES.md D1577, D1578, D1508. TEXT_MATCHES and
/// CONTAINS through a full-text index, filtered further and under a
/// grouping, give the same rows read on one node and spread over two
/// members, on the primary and on a backup, whose copies numbered the
/// documents in their own order of replay, and EXPLAIN shows the index
/// cut by its rows.
#[test]
fn a_fulltext_index_spreads_cut_by_row() {
    let filled = (0..ROWS)
        .step_by(500)
        .map(|first| {
            let values: Vec<String> = (first..first + 500)
                .map(|k| {
                    let words: Vec<&str> = (0..3).map(|i| WORDS[(k * 5 + i * 7) % 6]).collect();
                    format!("({k}, {}, 'row{k} {} grove{}')", k % 13, words.join(" "), k % 11)
                })
                .collect();
            format!("INSERT INTO F VALUES {}", values.join(", "))
        })
        .chain(["CREATE INDEX FB ON F (B) USING fulltext".to_owned(), "UPDATE F SET B = 'changed amber' WHERE MOD(K, 89) = 5".to_owned()])
        .collect();
    compared(&Case {
        name: "spread-fulltext",
        tables: "CREATE SCHEMA AUTHORIZATION Y CREATE TABLE F (K INTEGER NOT NULL PRIMARY KEY, G INTEGER, B VARCHAR(200))",
        filled,
        counted: "SELECT COUNT(*), SUM(G) FROM F",
        queries: &[
            "SELECT K, G FROM F WHERE TEXT_MATCHES(B, 'grove4') AND MOD(K, 7) = 0",
            "SELECT G, COUNT(*) FROM F WHERE TEXT_MATCHES(B, 'grove6 cedar') AND MOD(K, 3) = 1 GROUP BY G",
            r#"SELECT K FROM F WHERE CONTAINS(B, '"grove3" | "grove8"') = 1 AND MOD(K, 5) = 2"#,
        ],
        cut: "cut by rows of FB",
    });
}
