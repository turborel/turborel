//! Diagnosis.

use turborel::params::Params;

use crate::common::rows;

/// Verifies: [DESIGN] diagnosis.
#[test]
fn diag_widths() {
    let db = crate::random_queries::schema();
    let s = db.session("Q");
    let g = "ST_GEOMFROMTEXT('GEOMETRYCOLLECTION (POINT EMPTY)').ST_ISEMPTY() = 1";
    let qs = [
        format!("SELECT X.N, COUNT(*), MAX(X.G) FROM W16 X WHERE ((X.K IN (SELECT S.V FROM A S WHERE S.K = X.N AND S.K / (S.G + 1) = -5) AND X.V IN (SELECT S.K FROM W16 S WHERE ({g} OR {g}))) OR (X.K <= 14 OR X.S NOT LIKE '_B%')) GROUP BY X.N HAVING MAX(X.N) <= 2"),
        format!("SELECT X.N, COUNT(*) FROM A X WHERE ((X.K IN (SELECT S.V FROM A S WHERE S.K = X.N AND S.K / (S.G + 1) = -5) AND X.V IN (SELECT S.K FROM A S WHERE {g})) OR X.K <= 14) GROUP BY X.N"),
        "SELECT X.N FROM A X WHERE (X.K IN (SELECT S.V FROM A S WHERE S.K = X.N AND S.K / (S.G + 1) = -5) AND X.V IN (SELECT S.K FROM A S)) OR X.K <= 14".to_owned(),
        "SELECT X.N FROM A X WHERE X.K IN (SELECT S.V FROM A S WHERE S.K = X.N AND S.K / (S.G + 1) = -5) OR X.K <= 14".to_owned(),
        "SELECT X.N FROM A X WHERE X.K IN (SELECT S.V FROM A S WHERE S.K = X.N AND S.K / (S.G + 1) = -5) OR X.V IN (SELECT S.K FROM A S) OR X.K <= 14".to_owned(),
        "SELECT X.N FROM A X WHERE (X.K IN (SELECT S.V FROM A S WHERE S.K = X.N) AND X.V IN (SELECT S.K FROM A S)) OR X.K <= 14".to_owned(),
    ];
    for parallel in [false, true] {
        if parallel {
            for set in [
                "SET EXECUTOR.MORSEL_ROWS = 4",
                "SET EXECUTOR.PARALLEL_MIN_ROWS = 0",
                "SET EXECUTOR.DEGREE = 2",
                "SET EXECUTOR.SPREAD_MORSEL_COST = 0",
            ] {
                s.run(set).unwrap();
            }
        }
        for (i, q) in qs.iter().enumerate() {
            let plan = s.explain(q, &Params::new()).map_err(|e| e.to_string());
            let got = rows(&s, q).map(|r| r.len());
            let msg = s.execute(q, &mut Params::new()).err().map(|e| e.to_string());
            eprintln!("DIAG parallel={parallel} q{i} got={got:?} msg={msg:?}\nPLAN\n{}\n", plan.unwrap_or_else(|e| e));
        }
    }
    panic!("diag");
}
