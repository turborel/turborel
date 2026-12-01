//! Unit tests of a nearest read's split into parts (RULES.md R-TEST-1).

use super::split;
use crate::db::Database;
use crate::exec::Db;
use crate::physical::{NearestRead, PhysicalPlanner, Plan};

/// The nearest read in `plan`, under its projections, limits, sorts and
/// parts.
fn read_in(plan: &Plan) -> Option<&NearestRead> {
    if let Plan::Nearest(read) = plan {
        return Some(read);
    }
    if let Plan::Project { input, .. } | Plan::Limit { input, .. } | Plan::Sort { input, .. } | Plan::Filter { input, .. } = plan {
        return read_in(input);
    }
    let Plan::Parallel(p) = plan else { return None };
    read_in(&p.input)
}

/// Verifies: [DESIGN] RULES.md D1579, D1581. An approximate nearest read
/// through an inverted index, which serves only an approximate search, is
/// split into as many parts as asked, its index cutting the query as each
/// part searches it.
///
/// Regression test (R-TEST-7). The index was asked to cut the query bare
/// of its approximation, declined, and the read ran alone.
#[test]
fn an_approximate_read_of_an_inverted_index_is_split() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, SV VECTOR(100, 257))").unwrap();
    let a = db.session("A");
    for first in (0..2_000_u32).step_by(200) {
        let vectors: Vec<String> = (first..first.saturating_add(200))
            .map(|k| format!("({k}, TO_VECTOR('[100,[{},{}],[1.5,0.5]]', 100, 'FLOAT32', 'SPARSE'))", k % 37, (k % 11).saturating_add(50)))
            .collect();
        a.run(&format!("INSERT INTO T VALUES {}", vectors.join(", "))).unwrap();
    }
    a.commit().unwrap();
    a.run("CREATE VECTOR INDEX TSV ON T (SV) ORGANIZATION INVERTED").unwrap();
    a.commit().unwrap();
    let sql = "SELECT K FROM T ORDER BY VECTOR_DISTANCE(SV, TO_VECTOR('[100,[7,55],[1.0,0.25]]', 100, 'FLOAT32', 'SPARSE'), 'DOT') \
               FETCH APPROX FIRST 5 ROWS ONLY";
    let (st, optimized) = a.optimized(sql).unwrap();
    let plan = PhysicalPlanner::new(&st).plan(&optimized);
    let read = read_in(&plan).unwrap_or_else(|| panic!("{plan:?}"));
    assert!(read.approximate.is_some(), "an approximate read");
    let parts = split(&Db::of(&st), 0, read, 4).unwrap().expect("its index cuts it");
    assert_eq!(parts.morsels(), 4);
}
