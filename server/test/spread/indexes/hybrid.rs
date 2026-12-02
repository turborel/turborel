//! A hybrid index's text searches spread, cut by row as its full-text part
//! cuts them (RULES.md D1578, D1584), as every method's are compared
//! (`indexes.rs`). Its vector part's graph is logged, so every member's
//! copy has the primary's fingerprint and no member declines its parts.

use super::{Case, compared};

/// The rows of the table, as many as the full-text case's, so its text
/// part's rows read fill the morsels a spread over two members asks.
const ROWS: u32 = 20_000;

/// The words a text is made of.
const WORDS: [&str; 6] = ["amber", "birch", "cedar", "delta", "ember", "fjord"];

/// A vector of 8 dimensions of FLOAT32 of row `k`, near one of 12 centres.
fn dense(k: u32) -> String {
    let parts: Vec<String> = (0..8).map(|d| format!("{}", (k % 12) * 10 + (k * 7 + d * 3) % 9)).collect();
    format!("TO_VECTOR('[{}]', 8, 'FLOAT32')", parts.join(","))
}

/// The text of row `k`.
fn text(k: u32) -> String {
    let at = |i: u32| WORDS[usize::try_from((k * 5 + i * 7) % 6).unwrap_or(0)];
    format!("row{k} {} {} grove{}", at(0), at(1), k % 41)
}

/// Verifies: [EXTENSION] RULES.md D1508, D1578, D1584. TEXT_MATCHES through
/// a hybrid index of an HNSW part, filtered further and under a grouping,
/// gives the same rows read on one node and spread over two members, on
/// the primary and on a backup, and EXPLAIN shows it cut by rows.
#[test]
fn a_hybrid_index_spreads_its_text_searches_cut_by_row() {
    let filled = (0..ROWS)
        .step_by(500)
        .map(|first| {
            let values: Vec<String> = (first..first + 500).map(|k| format!("({k}, '{}', {}, {})", text(k), dense(k), k % 13)).collect();
            format!("INSERT INTO T VALUES {}", values.join(", "))
        })
        .chain(["CREATE HYBRID VECTOR INDEX TH ON T (B, V)".to_owned()])
        .collect();
    compared(&Case {
        name: "spread-hybrid",
        tables: "CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, B VARCHAR(100), V VECTOR(8, FLOAT32), G INTEGER)",
        filled,
        counted: "SELECT COUNT(*), SUM(G) FROM T",
        queries: &[
            "SELECT K, G FROM T WHERE TEXT_MATCHES(B, 'grove4') AND G = 3",
            "SELECT G, COUNT(*) FROM T WHERE TEXT_MATCHES(B, 'grove6 cedar') AND G < 3 GROUP BY G",
        ],
        cut: "cut by rows of TH",
    });
}
