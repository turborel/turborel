//! Diagnosis.

use turborel::params::Params;

use crate::common::{exec, rows};

/// Verifies: [DESIGN] diagnosis.
#[test]
fn diag_padded() {
    let db = crate::random_queries::schema();
    let (alone, parts) = (db.session("Q"), db.session("Q"));
    for set in ["SET EXECUTOR.MORSEL_ROWS = 4", "SET EXECUTOR.PARALLEL_MIN_ROWS = 0", "SET EXECUTOR.DEGREE = 2"] {
        exec(&parts, set).unwrap();
    }
    let qs = [
        "SELECT Y.G FROM A X LEFT JOIN C Y ON X.G = Y.G AND Y.N > 9 WHERE ((Y.V NOT BETWEEN 13 AND 2 AND X.S LIKE '%B%') OR NOT (X.K IN (SELECT S.V FROM C S WHERE S.V = Y.N AND S.G < 4)))",
        "SELECT X.K, X.G, X.N, X.S, X.V, Y.K, Y.G, Y.N, Y.S, Y.V FROM A X LEFT JOIN C Y ON X.G = Y.G AND Y.N > 9",
        "SELECT X.K, Y.N, Y.V FROM A X LEFT JOIN C Y ON X.G = Y.G AND Y.N > 9 WHERE ((Y.V NOT BETWEEN 13 AND 2 AND X.S LIKE '%B%') OR NOT (X.K IN (SELECT S.V FROM C S WHERE S.V = Y.N AND S.G < 4)))",
        "SELECT X.K FROM A X LEFT JOIN C Y ON X.G = Y.G AND Y.N > 9 WHERE (X.S LIKE '%B%' OR NOT (X.K IN (SELECT S.V FROM C S WHERE S.V = Y.N AND S.G < 4)))",
        "SELECT X.K FROM A X LEFT JOIN C Y ON X.G = Y.G AND Y.N > 9 WHERE (Y.V = 1 OR NOT (X.K IN (SELECT S.V FROM C S WHERE S.V = Y.N AND S.G < 4)))",
        "SELECT X.K FROM A X LEFT JOIN C Y ON X.G = Y.G AND Y.N > 0 WHERE ((Y.V NOT BETWEEN 13 AND 2 AND X.S LIKE '%B%') OR NOT (X.K IN (SELECT S.V FROM C S WHERE S.V = Y.N AND S.G < 4)))",
    ];
    for batches in ["ON", "OFF"] {
        for s in [&alone, &parts] {
            exec(s, &format!("SET EXECUTOR.BATCHES = '{batches}'")).unwrap();
        }
        for (i, q) in qs.iter().enumerate() {
            let a = rows(&alone, q);
            let p = rows(&parts, q);
            eprintln!("DIAG batches={batches} q{i} alone={:?} parts={:?}", a.as_ref().map(Vec::len), p.as_ref().map(Vec::len));
            if a != p {
                eprintln!(
                    "ALONE {:?}\nPARTS {:?}",
                    a.map(|r| r.into_iter().take(12).collect::<Vec<_>>()),
                    p.map(|r| r.into_iter().take(12).collect::<Vec<_>>())
                );
                eprintln!("PARTS PLAN\n{}\n", parts.explain(q, &Params::new()).unwrap().split("-- physical:").nth(1).unwrap_or_default());
            }
        }
    }
    panic!("diag");
}
