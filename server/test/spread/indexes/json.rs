//! The json index's parts spread, cut at its documents (RULES.md D1574,
//! D1508), as every method's are compared (`indexes.rs`).

use super::{Case, compared};

/// Verifies: [EXTENSION] RULES.md D1574, D1508. Calls of JSON_EXISTS and
/// JSON_VALUE through a json index, each filtered further, give the same
/// rows read on one node and spread over two members, on the primary and
/// on a backup, and EXPLAIN shows the index cut by its documents.
#[test]
fn a_json_index_spreads_cut_at_its_documents() {
    let filled = (0..6_000_usize)
        .step_by(500)
        .map(|first| {
            let values: Vec<String> =
                (first..first + 500).map(|n| format!(r#"({n}, '{{"kind":"k{}","n":{},"tags":["t{}"]}}')"#, n % 5, n % 13, n % 3)).collect();
            format!("INSERT INTO D VALUES {}", values.join(", "))
        })
        .chain(["CREATE INDEX D_DOC ON D (DOC) USING json".to_owned()])
        .collect();
    compared(&Case {
        name: "spread-json",
        tables: "CREATE SCHEMA AUTHORIZATION Y CREATE TABLE D (ID INTEGER NOT NULL, DOC VARCHAR(200))",
        filled,
        counted: "SELECT COUNT(*), SUM(ID) FROM D",
        queries: &[
            "SELECT ID FROM D WHERE JSON_EXISTS(DOC, 'lax $ ? (@.n == 3)') AND ID < 4000",
            "SELECT COUNT(*) FROM D WHERE JSON_VALUE(DOC, 'lax $.kind') = 'k2' AND ID > 1000",
        ],
        cut: "cut by documents of D_DOC",
    });
}
