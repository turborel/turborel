//! Bounded statistics keep useful spatial probes beyond an exact-count cap,
//! and a filter over a probe keeps a share of what it finds.

use super::*;

/// Verifies: [DESIGN] D35, D85. A window matching over 1000 candidates
/// can still use its spatial index. Its complete result agrees with both
/// integer-coordinate inclusion and a scan after dropping the index.
///
/// Regression test (R-TEST-7). An exact-count cutoff fell back to a
/// whole-table estimate here.
#[test]
fn broad_spatial_statistics_keep_selective_windows_indexed() {
    let db = registered();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE GRID (ID INTEGER, G GEOMETRY(0))").unwrap();
    let a = db.session("A");
    for start in (0..20_000_u32).step_by(200) {
        let values =
            (start..start + 200).map(|id| format!("({id}, ST_POINT({}, {}))", id % 200, id.checked_div(200).unwrap())).collect::<Vec<_>>();
        a.run(&format!("INSERT INTO GRID VALUES {}", values.join(","))).unwrap();
    }
    a.commit().unwrap();
    db.create_index("GRID_G", "A.GRID", &["G"], "rtree").unwrap();
    let sql = "SELECT ID FROM GRID WHERE ST_INTERSECTS(G, ST_MAKEENVELOPE(0, 0, 30, 40)) = 1";
    let plan = a.physical_plan(sql, &Params::new()).unwrap();
    assert!(plan.contains("IndexScan"), "{plan}");
    let mut indexed = rows(&a, sql).unwrap();
    indexed.sort();
    let mut expected =
        (0..20_000_u32).filter(|id| id % 200 <= 30 && id.checked_div(200).unwrap() <= 40).map(|id| id.to_string()).collect::<Vec<_>>();
    expected.sort();
    assert_eq!(indexed.len(), 1271);
    assert_eq!(indexed, expected);
    a.commit().unwrap();
    db.drop_index("GRID_G").unwrap();
    let mut scanned = rows(&a, sql).unwrap();
    scanned.sort();
    assert_eq!(indexed, scanned);
}

/// The estimate of the first line of `plan` holding `node`, if any.
fn est_of(plan: &str, node: &str) -> Option<f64> {
    let line = plan.lines().find(|l| l.trim_start().starts_with(node))?;
    let (_, after) = line.rsplit_once("est. rows=")?;
    after.split([',', ')']).next()?.parse().ok()
}

/// Verifies: [DESIGN] D85, D137. Over a spatial probe that decides its
/// call of each entry, the filter of the conjuncts left keeps a share of
/// the rows the probe finds, not all of them.
///
/// Regression test (R-TEST-7), which fails without its fix. The share was
/// taken of the whole table and capped at the probe's rows, so the filter
/// seemed to keep every row it read and its part was never spread.
#[test]
fn a_filter_over_a_deciding_spatial_probe_keeps_a_share_of_its_rows() {
    let db = registered();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE GRID (ID INTEGER, G GEOMETRY(0))").unwrap();
    let a = db.session("A");
    for start in (0..20_000_u32).step_by(200) {
        let values =
            (start..start + 200).map(|id| format!("({id}, ST_POINT({}, {}))", id % 200, id.checked_div(200).unwrap())).collect::<Vec<_>>();
        a.run(&format!("INSERT INTO GRID VALUES {}", values.join(","))).unwrap();
    }
    a.commit().unwrap();
    db.create_index("GRID_G", "A.GRID", &["G"], "rtree").unwrap();
    let sql = "SELECT ID FROM GRID WHERE ST_INTERSECTS(G, ST_MAKEENVELOPE(0, 0, 30, 40)) = 1 AND ID < 5000";
    let plan = a.physical_plan(sql, &Params::new()).unwrap();
    let (Some(probed), Some(kept)) = (est_of(&plan, "IndexScan"), est_of(&plan, "Filter")) else {
        panic!("an index scan under a filter:\n{plan}")
    };
    assert!(kept < probed, "{plan}");
    let mut found = rows(&a, sql).unwrap();
    found.sort();
    let mut expected =
        (0..5_000_u32).filter(|id| id % 200 <= 30 && id.checked_div(200).unwrap() <= 40).map(|id| id.to_string()).collect::<Vec<_>>();
    expected.sort();
    assert_eq!(found, expected);
}
