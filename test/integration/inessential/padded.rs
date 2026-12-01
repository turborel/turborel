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
        "SELECT Y.G FROM A X LEFT JOIN C Y ON X.G = Y.G AND Y.N > 9 WHERE NOT (X.K IN (SELECT S.V FROM C S WHERE S.V = Y.N AND S.G < 4))",
        "SELECT Y.G FROM A X LEFT JOIN C Y ON X.G = Y.G AND Y.N > 9 WHERE NOT (X.K IN (SELECT S.V FROM C S WHERE S.V = Y.N))",
        "SELECT Y.G FROM A X LEFT JOIN C Y ON X.G = Y.G AND Y.N > 9 WHERE NOT EXISTS (SELECT 1 FROM C S WHERE S.V = Y.N AND S.V = X.K)",
        "SELECT X.K FROM A X WHERE NOT (X.K IN (SELECT S.V FROM C S WHERE S.V = X.N AND S.G < 4))",
        "SELECT X.K FROM A X WHERE X.G = 1 OR NOT (X.K IN (SELECT S.V FROM C S WHERE S.V = X.N AND S.G < 4))",
    ];
    for (i, q) in qs.iter().enumerate() {
        let a = rows(&alone, q).map(|r| r.len());
        let p = rows(&parts, q).map(|r| r.len());
        eprintln!("DIAG q{i} alone={a:?} parts={p:?}");
        if a != p {
            eprintln!("ALONE\n{}\nPARTS\n{}\n", alone.explain(q, &Params::new()).unwrap(), parts.explain(q, &Params::new()).unwrap());
        }
    }
    panic!("diag");
}
