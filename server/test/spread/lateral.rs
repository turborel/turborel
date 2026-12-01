//! Lateral derived tables spread by their outer rows (RULES.md D1605).
//! A part with a lateral step is cut by its input's rows, and each member
//! runs the lateral's query, planned once with slots, for each row of the
//! morsels it reads, at the asking node's snapshot. Each query gives the
//! same rows read on one node and spread over the two other members, on
//! the primary and on a backup, as every index method's are compared
//! (`indexes.rs`).

use super::indexes::{Case, compared};

/// The outer rows.
const OUTER: u32 = 600;

/// The vectors under the IVF index, enough to train it.
const VECTORS: u32 = 1_000;

/// A vector of 4 dimensions made of `k`.
fn vector(k: u32) -> String {
    format!("TO_VECTOR('[{},{},{},{}]', 4, 'FLOAT32')", k % 7, k % 11, k % 13, k % 17)
}

/// The statements filling O (K, G, Q), G null of every 300th row, whose
/// morsel a member declines and the asking node reads (RULES.md D1519); I
/// (G, R), 40 rows of each G; and V (K, W) with its IVF index.
fn filled() -> Vec<String> {
    let outer: Vec<String> = (0..OUTER)
        .map(|k| {
            let g = if k % 300 == 7 { "NULL".to_owned() } else { (k % 30).to_string() };
            format!("({k}, {g}, {})", vector(k))
        })
        .collect();
    let inner: Vec<String> = (0..30).flat_map(|g| (0..40).map(move |r| format!("({g}, {r})"))).collect();
    let vectors = (0..VECTORS).step_by(250).map(|first| {
        let values: Vec<String> = (first..first + 250).map(|k| format!("({k}, {})", vector(k * 3))).collect();
        format!("INSERT INTO V VALUES {}", values.join(", "))
    });
    [format!("INSERT INTO O VALUES {}", outer.join(", ")), format!("INSERT INTO I VALUES {}", inner.join(", "))]
        .into_iter()
        .chain(vectors)
        .chain(["CREATE INDEX V_W ON V (W) USING ivf WITH (IVF.METRIC = EUCLIDEAN, IVF.PROBES = 6)".to_owned()])
        .collect()
}

/// Verifies: [EXTENSION] RULES.md D1605, D1508, D1519. A lateral query
/// probing a B-link index for each outer row, one reading an IVF index's
/// nearest rows for each outer row's vector, one of a batch of query
/// vectors written as a VALUES list, one counting rows for each outer
/// row, and a LEFT lateral whose rows of a
/// null outer value its members decline and the asking node reads, each
/// give the same rows read on one node and spread over two members, on the
/// primary and on a backup, and EXPLAIN shows each part cut by outer rows.
#[test]
fn lateral_queries_spread_by_their_outer_rows() {
    let batch: Vec<String> = (0..200).map(|k| format!("({k}, {})", vector(k * 5))).collect();
    let probe = "SELECT O.K, T.R FROM O, LATERAL (SELECT R FROM I WHERE I.G = O.G AND MOD(R, 7) = 0 \
                 ORDER BY R DESC FETCH FIRST 3 ROWS ONLY) AS T";
    let nearest = "SELECT O.K, T.K FROM O, LATERAL (SELECT V.K FROM V WHERE MOD(V.K, 3) = 0 \
                   ORDER BY L2_DISTANCE(V.W, O.Q) FETCH APPROX FIRST 2 ROWS ONLY) AS T";
    let batched = format!(
        "SELECT B.N, T.K FROM (VALUES {}) AS B (N, Q), LATERAL (SELECT V.K FROM V WHERE MOD(V.K, 3) = 1 \
         ORDER BY L2_DISTANCE(V.W, B.Q), V.K FETCH FIRST 3 ROWS ONLY) AS T",
        batch.join(", ")
    );
    let left = "SELECT O.K, T.R FROM O LEFT JOIN LATERAL (SELECT R FROM I WHERE I.G = O.G AND MOD(R, 5) = MOD(O.K, 5)) AS T ON TRUE";
    let counted = "SELECT O.K, T.N FROM O, LATERAL (SELECT COUNT(*) FROM I WHERE I.G = O.G AND MOD(R, 4) = MOD(O.K, 4)) AS T (N)";
    compared(&Case {
        name: "spread-lateral",
        tables: "CREATE SCHEMA AUTHORIZATION Y \
                 CREATE TABLE O (K INTEGER NOT NULL PRIMARY KEY, G INTEGER, Q VECTOR(4, FLOAT32)) \
                 CREATE TABLE I (G INTEGER NOT NULL, R INTEGER NOT NULL, PRIMARY KEY (G, R)) \
                 CREATE TABLE V (K INTEGER NOT NULL PRIMARY KEY, W VECTOR(4, FLOAT32))",
        filled: filled(),
        counted: "SELECT (SELECT COUNT(*) FROM O), (SELECT COUNT(*) FROM I), (SELECT COUNT(*) FROM V)",
        queries: &[probe, nearest, &batched, left, counted],
        cut: "cut by outer rows",
    });
}
