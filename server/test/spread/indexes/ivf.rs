//! An IVF index's nearest reads spread, their searches of the k nearest
//! in rounds of its lists (RULES.md D1579, D1580), as every method's are
//! compared (`indexes.rs`). The backups take what the primary trained from
//! its log, so their lists hold the rows the primary's hold.

use super::{Case, compared_in};

/// The rows of the table.
const ROWS: u32 = 3_000;

/// A vector of 8 dimensions of FLOAT32 of row `k`, near one of 12 centres.
fn dense(k: u32) -> String {
    let parts: Vec<String> = (0..8).map(|d| format!("{}", (k % 12) * 10 + (k * 7 + d * 3) % 9)).collect();
    format!("TO_VECTOR('[{}]', 8, 'FLOAT32')", parts.join(","))
}

/// Verifies: [EXTENSION] RULES.md D94, D1508, D1579, D1580. FETCH APPROX
/// of a EUCLIDEAN distance through an IVF index, alone, with a condition
/// on another column, selecting the vectors with their distances, and
/// with a condition on K asked of each candidate as the index searches,
/// which refuses four rows in five of every list and so widens past the
/// lists probed, gives the same rows read on one node and spread over two
/// members, on the primary and on a backup, members giving morsels of
/// each, and EXPLAIN shows its search cut by lists in rounds. The search
/// widening past its lists was read alone, as each part declined
/// (R-TEST-7).
#[test]
fn an_ivf_index_spreads_its_nearest_reads_cut_by_lists() {
    let filled = (0..ROWS)
        .step_by(250)
        .map(|first| {
            let values: Vec<String> = (first..first + 250).map(|k| format!("({k}, {}, {})", dense(k), k % 3)).collect();
            format!("INSERT INTO T VALUES {}", values.join(", "))
        })
        .chain(["CREATE INDEX TV ON T (V) USING ivf WITH (IVF.METRIC = EUCLIDEAN, IVF.PROBES = 6)".to_owned()])
        .collect();
    let near = dense(1_234);
    let first = format!("SELECT K FROM T ORDER BY VECTOR_DISTANCE(V, {near}, 'EUCLIDEAN') FETCH APPROX FIRST 5 ROWS ONLY");
    let kept = format!("SELECT K, C FROM T WHERE C = 1 ORDER BY VECTOR_DISTANCE(V, {near}, 'EUCLIDEAN') FETCH APPROX FIRST 7 ROWS ONLY");
    let distance = format!("VECTOR_DISTANCE(V, {near}, 'EUCLIDEAN')");
    let selected = format!("SELECT K, V, {distance} FROM T ORDER BY {distance} FETCH APPROX FIRST 6 ROWS ONLY");
    let asked = format!(
        "SELECT K, C FROM T WHERE K < 600 ORDER BY VECTOR_DISTANCE(V, {near}, 'EUCLIDEAN') FETCH APPROX FIRST 7 ROWS ONLY HINT (VECTOR_INFILTER)"
    );
    // One worker a member, so the costing finds two members worth a read
    // whose filter it cannot estimate.
    compared_in(
        &Case {
            name: "spread-ivf",
            tables: "CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V VECTOR(8, FLOAT32), C INTEGER)",
            filled,
            counted: "SELECT COUNT(*), SUM(C) FROM T",
            queries: &[&first, &kept, &selected, &asked],
            cut: "cut by lists of TV in rounds",
        },
        &["SET EXECUTOR.SPREAD_WORKERS = 1"],
    );
}
