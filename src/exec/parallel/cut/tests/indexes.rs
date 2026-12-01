//! A part reading through an index of a spatial or a sparse column, its
//! fragment made where it is asked and run as a member runs it, gives
//! morsel by morsel the rows it gives where made (RULES.md D1508, D1509,
//! D1573, D1579).

use super::{Database, PhysicalPlanner, Plan, Value, spread_alike};

/// A database of a table S of 6,000 points on a grid of 100 a side and
/// its R-tree, and a table T of as many sparse vectors and its inverted
/// index, its parts read on two threads in morsels of 64 rows.
fn database() -> Database {
    let db = Database::new();
    db.set_setting("SQL.FUNCTION_CALLS", &Value::Char("ON".into())).unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE S (K INTEGER NOT NULL PRIMARY KEY, SHAPE GEOMETRY(0))
           CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, SV VECTOR(100, 257))",
    )
    .unwrap();
    let a = db.session("A");
    for first in (0..6_000_u32).step_by(250) {
        let points: Vec<String> = (first..first.saturating_add(250))
            .map(|k| format!("({k}, ST_POINT({}, {}))", k % 100, k.checked_div(100).unwrap_or(0)))
            .collect();
        a.run(&format!("INSERT INTO S VALUES {}", points.join(", "))).unwrap();
        let vectors: Vec<String> = (first..first.saturating_add(250))
            .map(|k| format!("({k}, TO_VECTOR('[100,[{},{}],[1.5,0.5]]', 100, 'FLOAT32', 'SPARSE'))", k % 37, (k % 11).saturating_add(50)))
            .collect();
        a.run(&format!("INSERT INTO T VALUES {}", vectors.join(", "))).unwrap();
    }
    a.commit().unwrap();
    a.run("CREATE INDEX SS ON S (SHAPE) USING rtree").unwrap();
    a.commit().unwrap();
    a.run("CREATE VECTOR INDEX TSV ON T (SV) ORGANIZATION INVERTED").unwrap();
    a.commit().unwrap();
    for (name, n) in [("EXECUTOR.MORSEL_ROWS", 64), ("EXECUTOR.PARALLEL_MIN_ROWS", 0), ("EXECUTOR.DEGREE", 2)] {
        db.set_setting(name, &Value::Exact(crate::value::Decimal::new(n, 0))).unwrap();
    }
    db
}

/// The input of the first part of `plan`.
fn part_of(plan: &Plan) -> Option<Plan> {
    match plan {
        Plan::Parallel(p) => Some(p.input.clone()),
        Plan::Project { input, .. } | Plan::Limit { input, .. } | Plan::Sort { input, .. } | Plan::Aggregate { input, .. } => {
            part_of(input)
        }
        _ => None,
    }
}

/// Verifies: [DESIGN] RULES.md D1508, D1509, D1573, D1579. A window and a
/// distance of a geometry through an R-tree, each deciding its call of
/// each entry, and a nearest read through an inverted index, made where
/// asked and run as a member runs them, give each morsel's rows alike.
#[test]
fn a_spatial_or_nearest_part_gives_each_morsel_alike_where_it_is_sent() {
    let db = database();
    let a = db.session("A");
    for sql in [
        "SELECT K FROM S WHERE ST_INTERSECTS(SHAPE, ST_GEOMFROMTEXT('POLYGON ((10 10, 60 10, 60 40, 10 40, 10 10))', 0)) = 1 AND K < 3000",
        "SELECT K FROM S WHERE ST_DISTANCE(SHAPE, ST_GEOMFROMTEXT('POINT (50 30)', 0)) <= 20 AND K < 3000",
        "SELECT K FROM T ORDER BY VECTOR_DISTANCE(SV, TO_VECTOR('[100,[7,55],[1.0,0.25]]', 100, 'FLOAT32', 'SPARSE'), 'DOT') \
         FETCH APPROX FIRST 5 ROWS ONLY",
    ] {
        let (st, optimized) = a.optimized(sql).unwrap();
        let plan = PhysicalPlanner::new(&st).plan(&optimized);
        let part = part_of(&plan).unwrap_or_else(|| panic!("{sql}: a part\n{plan:?}"));
        spread_alike(std::slice::from_ref(&db), &part, 0);
    }
}
