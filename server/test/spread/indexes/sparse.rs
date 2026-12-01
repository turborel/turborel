//! An inverted index's nearest reads spread, their searches cut by row
//! (RULES.md D1579, D1581), as every method's are compared (`indexes.rs`).

use super::{Case, compared};

/// The rows of the table.
const ROWS: u32 = 3_000;

/// `entries`, (dimension, weight) pairs, as a sparse vector of 100
/// dimensions of FLOAT32 weights.
fn sparse(entries: &[(u32, f64)]) -> String {
    let dims: Vec<String> = entries.iter().map(|(d, _)| d.to_string()).collect();
    let weights: Vec<String> = entries.iter().map(|(_, w)| format!("{w}")).collect();
    format!("TO_VECTOR('[100,[{}],[{}]]', 100, 'FLOAT32', 'SPARSE')", dims.join(","), weights.join(","))
}

/// Verifies: [EXTENSION] RULES.md D1508, D1579, D1581. FETCH APPROX of a
/// DOT distance through an inverted index, alone and with a condition on
/// another column, gives the same rows read on one node and spread over
/// two members, on the primary and on a backup, and EXPLAIN shows its
/// search cut by row.
#[test]
fn an_inverted_index_spreads_its_nearest_reads_cut_by_row() {
    let filled = (0..ROWS)
        .step_by(250)
        .map(|first| {
            let values: Vec<String> = (first..first + 250)
                .map(|k| format!("({k}, {}, {})", sparse(&[(k % 37, 1.0 + f64::from(k % 101) / 10.0), (k % 11 + 50, 0.5)]), k % 3))
                .collect();
            format!("INSERT INTO T VALUES {}", values.join(", "))
        })
        .chain(["CREATE VECTOR INDEX TSV ON T (SV) ORGANIZATION INVERTED".to_owned()])
        .collect();
    let near = sparse(&[(7, 1.0), (55, 0.25)]);
    let first = format!("SELECT K FROM T ORDER BY VECTOR_DISTANCE(SV, {near}, 'DOT') FETCH APPROX FIRST 5 ROWS ONLY");
    let kept = format!("SELECT K, C FROM T WHERE C = 1 ORDER BY VECTOR_DISTANCE(SV, {near}, 'DOT') FETCH APPROX FIRST 7 ROWS ONLY");
    compared(&Case {
        name: "spread-sparse",
        tables: "CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, SV VECTOR(100, 257), C INTEGER)",
        filled,
        counted: "SELECT COUNT(*), SUM(C) FROM T",
        queries: &[&first, &kept],
        cut: "cut by rows of TSV",
    });
}
