//! Spatial probes priced by the geometry column's statistics (D137). They
//! use the rows a window meets from the envelope grid, the vertices each
//! row's evaluation tests, and how closely the rows a probe fetches lie.

use super::*;

/// The table `name` of `values`, each `(id, geometry SQL)`, inserted in
/// the order given, indexed by an rtree, its statistics gathered.
fn loaded(db: &Database, name: &str, values: &[(u32, String)]) {
    let a = db.session("A");
    a.run(&format!("CREATE TABLE {name} (ID INTEGER, G GEOMETRY(0))")).unwrap();
    for chunk in values.chunks(200) {
        let rows = chunk.iter().map(|(id, g)| format!("({id}, {g})")).collect::<Vec<_>>();
        a.run(&format!("INSERT INTO {name} VALUES {}", rows.join(","))).unwrap();
    }
    a.commit().unwrap();
    db.create_index(&format!("{name}_G"), &format!("A.{name}"), &["G"], "rtree").unwrap();
    db.analyze(&format!("A.{name}")).unwrap();
}

fn schema() -> Database {
    let db = registered();
    db.schema("CREATE SCHEMA AUTHORIZATION A").unwrap();
    db
}

/// The ids 0 to `n - 1`, in order or scattered by a step prime to `n`.
fn order(n: u32, scattered: bool) -> Vec<u32> {
    (0..n).map(|i| if scattered { i.wrapping_mul(7_919) % n } else { i }).collect()
}

/// The number EXPLAIN's spatial note gives after `label`.
fn noted(plan: &str, label: &str) -> f64 {
    let note = plan.split("[spatial: ").nth(1).unwrap_or_else(|| panic!("no note in {plan}"));
    let after = note.split(&format!("{label}=")).nth(1).unwrap_or_else(|| panic!("no {label} in {plan}"));
    after.split([',', ' ', ']']).next().unwrap().parse().unwrap()
}

/// Verifies: [DESIGN] D137. Once a geometry column's statistics are
/// gathered, a broad window's rows are estimated from its envelope grid,
/// not the tree, near the rows it meets. EXPLAIN shows the estimate, the
/// vertices, the clustering and both costs, and the rows are a scan's.
#[test]
fn broad_windows_are_estimated_from_the_envelope_grid() {
    let db = schema();
    let points: Vec<_> = (0..20_000_u32).map(|id| (id, format!("ST_POINT({}, {})", id % 200, id.div_euclid(200)))).collect();
    loaded(&db, "GRID", &points);
    let a = db.session("A");
    let sql = "SELECT ID FROM GRID WHERE ST_INTERSECTS(G, ST_MAKEENVELOPE(0, 0, 30, 40)) = 1";
    let plan = a.physical_plan(sql, &Params::new()).unwrap();
    assert!(plan.contains("IndexScan") && plan.contains("by statistics"), "{plan}");
    let est = noted(&plan, "est. rows");
    assert!((est - 1271.0_f64).abs() < 1271.0_f64 * 0.15_f64, "{plan}");
    assert!(noted(&plan, "vertices") > 0.0_f64 && noted(&plan, "scan cost") > noted(&plan, "probe cost"), "{plan}");
    assert!(noted(&plan, "clustering") > 0.9_f64, "{plan}");
    assert_eq!(rows(&a, sql).unwrap().len(), 1271);
    let narrow = a.physical_plan("SELECT ID FROM GRID WHERE ST_INTERSECTS(G, ST_POINT(3, 3)) = 1", &Params::new()).unwrap();
    assert!(narrow.contains("by the index"), "a window of few rows is counted by the index: {narrow}");
}

/// Verifies: [DESIGN] D137. Rows laid out in space are fetched near each
/// other, so a probe of three tenths of them costs less than a scan, and
/// the same rows in no spatial order are scanned. For MC/DC, clustering
/// alone differs between the two tables.
#[test]
fn clustered_rows_keep_a_broad_probe_and_scattered_rows_scan() {
    let db = schema();
    for (name, scattered) in [("LAID", false), ("STREWN", true)] {
        let points: Vec<_> =
            order(20_000, scattered).into_iter().map(|id| (id, format!("ST_POINT({}, {})", id % 200, id.div_euclid(200)))).collect();
        loaded(&db, name, &points);
    }
    let a = db.session("A");
    let window = "ST_INTERSECTS(G, ST_MAKEENVELOPE(0, 0, 59.5, 100)) = 1";
    let laid = a.physical_plan(&format!("SELECT ID FROM LAID WHERE {window}"), &Params::new()).unwrap();
    let strewn = a.physical_plan(&format!("SELECT ID FROM STREWN WHERE {window}"), &Params::new()).unwrap();
    assert!(laid.contains("IndexScan") && noted(&laid, "clustering") > 0.9_f64, "{laid}");
    assert!(strewn.contains("SeqScan") && noted(&strewn, "clustering") < 0.2_f64, "{strewn}");
    let mut found = [
        rows(&a, &format!("SELECT ID FROM LAID WHERE {window}")).unwrap(),
        rows(&a, &format!("SELECT ID FROM STREWN WHERE {window}")).unwrap(),
    ];
    for ids in &mut found {
        ids.sort();
    }
    assert_eq!(found[0].len(), 6_000);
    assert_eq!(found[0], found[1]);
}

/// The rows the Filter line of `plan` over `table` is estimated to keep,
/// or, of an index scan deciding the conjunct of each entry under no
/// filter (D85), the scan's.
fn filter_est(plan: &str, table: &str) -> f64 {
    let physical = plan.split("-- physical:").nth(1).unwrap_or(plan);
    let judges = |l: &&str| (l.contains("Filter ") || l.contains("decided of each entry")) && l.contains(&format!("{table}.G"));
    let line = physical.lines().find(judges).unwrap_or_else(|| panic!("no filter in {plan}"));
    let est = line.rsplit("(est. rows=").next().unwrap();
    est.split([',', ')']).next().unwrap().parse().unwrap_or_else(|_| panic!("{line}"))
}

/// Verifies: [DESIGN] D137. The filter over a table access, or the index
/// scan deciding the windowed conjunct of each entry in its place (D85),
/// estimates it to keep the rows the spatial probe priced is estimated to
/// find, read by the probe or by a scan, so EXPLAIN agrees with itself.
#[test]
fn the_filter_keeps_the_spatial_estimate() {
    let db = schema();
    for (name, scattered) in [("LAID", false), ("STREWN", true)] {
        let points: Vec<_> =
            order(20_000, scattered).into_iter().map(|id| (id, format!("ST_POINT({}, {})", id % 200, id.div_euclid(200)))).collect();
        loaded(&db, name, &points);
    }
    let a = db.session("A");
    let window = "ST_INTERSECTS(G, ST_MAKEENVELOPE(0, 0, 59.5, 100)) = 1";
    for table in ["LAID", "STREWN"] {
        let plan = a.physical_plan(&format!("SELECT ID FROM {table} WHERE {window}"), &Params::new()).unwrap();
        let (filter, stated) = (filter_est(&plan, table), noted(&plan, "est. rows"));
        assert!((filter - stated).abs() < 1.0_f64 && stated > 5_000.0_f64, "{plan}");
    }
}

/// A regular polygon of `sides` sides inscribed in the cell `(x, y)`.
fn polygon(x: u32, y: u32, sides: u32) -> String {
    let (cx, cy) = (f64::from(x) + 0.5_f64, f64::from(y) + 0.5_f64);
    let ring = (0..=sides)
        .map(|k| {
            let angle = std::f64::consts::TAU * f64::from(k % sides) / f64::from(sides);
            format!("{} {}", cx + 0.4_f64 * angle.cos(), cy + 0.4_f64 * angle.sin())
        })
        .collect::<Vec<_>>();
    format!("ST_GEOMFROMTEXT('POLYGON (({}))')", ring.join(", "))
}

/// Verifies: [DESIGN] D137. A spatial conjunct's evaluation grows with
/// its rows' vertices, which a scan pays of every row and a probe of the
/// rows it finds, so the same window over squares is scanned and over
/// polygons of 200 vertices probed. For MC/DC, vertices alone differ.
#[test]
fn many_vertices_turn_a_scan_into_a_probe() {
    let db = schema();
    for (name, sides) in [("SQUARES", 4_u32), ("ROUNDS", 199)] {
        let shapes: Vec<_> = order(3_000, true).into_iter().map(|id| (id, polygon(id % 60, id.div_euclid(60), sides))).collect();
        loaded(&db, name, &shapes);
    }
    let a = db.session("A");
    let window = "ST_INTERSECTS(G, ST_MAKEENVELOPE(0, -1, 17.95, 51)) = 1";
    let squares = a.physical_plan(&format!("SELECT ID FROM SQUARES WHERE {window}"), &Params::new()).unwrap();
    let rounds = a.physical_plan(&format!("SELECT ID FROM ROUNDS WHERE {window}"), &Params::new()).unwrap();
    assert!(squares.contains("SeqScan") && noted(&squares, "vertices") < 20.0_f64, "{squares}");
    assert!(rounds.contains("IndexScan") && noted(&rounds, "vertices") > 150.0_f64, "{rounds}");
    assert_eq!(rows(&a, &format!("SELECT ID FROM SQUARES WHERE {window}")).unwrap().len(), 900);
    assert_eq!(rows(&a, &format!("SELECT ID FROM ROUNDS WHERE {window}")).unwrap().len(), 900);
}

/// The rows EXPLAIN estimates each probe of `plan` finds.
fn each_probe(plan: &str) -> f64 {
    let after = plan.split("est. rows each=").nth(1).unwrap_or_else(|| panic!("no probe in {plan}"));
    after.split([',', ')']).next().unwrap().parse().unwrap()
}

/// Verifies: [DESIGN] D137, D138. A probe of an indexed table by the rows
/// of another is estimated to find the share of its geometries an outer
/// geometry meets, by both columns' envelope statistics, so the estimate
/// follows them. Squares over the lattice meet a point each, and the same
/// squares far from it meet none. The range guess would be thousands.
#[test]
fn a_join_probe_is_estimated_from_both_tables_envelopes() {
    let db = schema();
    let points: Vec<_> = (0..20_000_u32).map(|id| (id, format!("ST_POINT({}, {})", id % 200, id.div_euclid(200)))).collect();
    loaded(&db, "GRID", &points);
    let a = db.session("A");
    for (name, from) in [("NEAR", 0_u32), ("FAR", 5_000)] {
        a.run(&format!("CREATE TABLE {name} (ID INTEGER, G GEOMETRY(0))")).unwrap();
        let square = |n: u32| {
            let (low, high) = (f64::from(from + n * 10) - 0.5_f64, f64::from(from + n * 10) + 0.5_f64);
            format!("({n}, ST_MAKEENVELOPE({low}, {low}, {high}, {high}))")
        };
        let squares: Vec<_> = (0..10_u32).map(square).collect();
        a.run(&format!("INSERT INTO {name} VALUES {}", squares.join(","))).unwrap();
        a.commit().unwrap();
        db.analyze(&format!("A.{name}")).unwrap();
    }
    let probe = |outer: &str| {
        let sql = format!("SELECT O.ID, P.ID FROM {outer} O JOIN GRID P ON ST_INTERSECTS(P.G, O.G) = 1");
        each_probe(&a.physical_plan(&sql, &Params::new()).unwrap())
    };
    let (near, far) = (probe("NEAR"), probe("FAR"));
    assert!(near < 10.0_f64, "a square meets a point or none, estimated {near}");
    assert!(far < 1.0_f64 && far <= near, "squares away from the lattice meet none, estimated {far}");
}
