//! Values of kinds built in in a part's bytes (RULES.md D1509, R-TEST-1).
//! A geometry goes and is read back, and so do the plans of a spatial
//! probe deciding its call and of a nearest read of a sparse vector, which
//! hold one. A value of a kind no member is sure to hold keeps the part
//! home.

use super::{Plan, cuts, decode, encode, filtered, found, planned, projected, round_trip, state_of};
use crate::db::{Database, Session};
use crate::index::Probe;
use crate::logical::Expr;
use crate::value::Value;

/// Schema A of a table S of `rows` points on a grid of 100 a side and
/// its R-tree, and a table T of sparse vectors and its inverted index.
fn database(rows: u32) -> (Database, Session) {
    let db = Database::new();
    db.set_setting("SQL.FUNCTION_CALLS", &Value::Char("ON".into())).unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE S (K INTEGER NOT NULL PRIMARY KEY, SHAPE GEOMETRY(0))
           CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, SV VECTOR(100, 257))",
    )
    .unwrap();
    let a = db.session("A");
    for first in (0..rows).step_by(200) {
        let points: Vec<String> = (first..first.saturating_add(200))
            .map(|k| format!("({k}, ST_POINT({}, {}))", k % 100, k.checked_div(100).unwrap_or(0)))
            .collect();
        a.run(&format!("INSERT INTO S VALUES {}", points.join(", "))).unwrap();
        let vectors: Vec<String> = (first..first.saturating_add(200))
            .map(|k| format!("({k}, TO_VECTOR('[100,[{},{}],[1.5,0.5]]', 100, 'FLOAT32', 'SPARSE'))", k % 37, (k % 11).saturating_add(50)))
            .collect();
        a.run(&format!("INSERT INTO T VALUES {}", vectors.join(", "))).unwrap();
    }
    a.commit().unwrap();
    a.run("CREATE INDEX SS ON S (SHAPE) USING rtree").unwrap();
    a.commit().unwrap();
    a.run("CREATE VECTOR INDEX TSV ON T (SV) ORGANIZATION INVERTED").unwrap();
    a.commit().unwrap();
    (db, a)
}

/// Verifies: [DESIGN] RULES.md D1509. A geometry, of a kind built in, goes
/// and is read back as written, and a value of a kind not registered here
/// keeps its part home.
#[test]
fn a_value_of_a_kind_built_in_goes() {
    let (db, _a) = database(0);
    let st = state_of(&db);
    let point = crate::geometry::Geometry::from_wkt("POINT (1.5 -3)", 4326).unwrap().to_value();
    round_trip(&st, &projected(vec![Expr::Const(point)]));
    let unknown = crate::value::types::unregistered("PLUGGED", "x", &[1]);
    assert!(encode(&projected(vec![Expr::Const(unknown)]), &st, &[]).is_none(), "a kind no member is sure to hold");
}

/// Verifies: [DESIGN] RULES.md D85, D1509, D1571. The index scan of a
/// spatial window over an R-tree, deciding its call of each entry, goes
/// and is read back as planned, its window a geometry.
#[test]
fn a_spatial_probe_deciding_its_call_goes() {
    let (_db, a) = database(4_000);
    let sql = "SELECT K FROM S WHERE ST_INTERSECTS(SHAPE, ST_GEOMFROMTEXT('POLYGON ((0 0, 9 0, 9 9, 0 9, 0 0))', 0)) = 1 AND K < 2000";
    let (st, plan) = planned(&a, sql);
    let scan = found(&plan, &|p| matches!(p, Plan::IndexScan { decided: Some(_), .. })).unwrap_or_else(|| panic!("{plan:?}"));
    let Plan::IndexScan { probe: Probe::Predicate { predicate, value }, decided: Some(decided), .. } = &scan else { panic!("{scan:?}") };
    let goes = |sent: Plan| encode(&sent, &st, &[]).is_some();
    assert!(goes(projected(vec![Expr::Const(value.clone())])), "its window {value:?}");
    let call = Expr::Call(predicate.function.clone(), vec![Expr::Column(0), Expr::Const(value.clone())]);
    assert!(goes(projected(vec![call])), "its call of {:?}", predicate.function);
    assert!(goes(filtered(decided.cond.clone())), "its decided conjunct {:?}", decided.cond);
    let bytes = encode(&scan, &st, &cuts()).unwrap_or_else(|| panic!("a member reads it alone: {scan:?}"));
    assert_eq!(format!("{:?}", decode(&bytes, &st).unwrap().plan), format!("{scan:?}"));
}

/// Verifies: [DESIGN] RULES.md D1509, D1579. A nearest read of a sparse
/// vector through its inverted index goes and is read back as planned,
/// its query a vector.
#[test]
fn a_nearest_read_of_a_sparse_vector_goes() {
    let (_db, a) = database(2_000);
    let sql = "SELECT K FROM T ORDER BY VECTOR_DISTANCE(SV, TO_VECTOR('[100,[7,55],[1.0,0.25]]', 100, 'FLOAT32', 'SPARSE'), 'DOT') \
               FETCH APPROX FIRST 5 ROWS ONLY";
    let (st, plan) = planned(&a, sql);
    let read = found(&plan, &|p| matches!(p, Plan::Nearest(_))).unwrap_or_else(|| panic!("{plan:?}"));
    let bytes = encode(&read, &st, &cuts()).unwrap_or_else(|| panic!("a member reads it alone: {read:?}"));
    // What order its index cuts it in is not sent, as the member cuts
    // where it is told.
    let Plan::Nearest(mut sent) = read else { panic!("{read:?}") };
    assert_eq!(sent.cut, Some("row"), "an inverted index cuts by row");
    sent.cut = None;
    assert_eq!(format!("{:?}", decode(&bytes, &st).unwrap().plan), format!("{:?}", Plan::Nearest(sent)));
}
