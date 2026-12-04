//! Unit tests of a snapshot read back as written (RULES.md R-TEST-1).

use super::*;
use crate::catalog::QualifiedName;
use crate::db::Database;

/// Verifies: [DESIGN] RULES.md D25, D43, D62, a snapshot of the
/// definitions. Of every kind of table, column, constraint, view, index,
/// sequence generator, privilege, SQL-invoked routine, property graph,
/// setting, user and owner there is, and of the counters, it reads back
/// exactly as written.
#[test]
fn a_snapshot_reads_back_as_written() {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE P (K INTEGER NOT NULL PRIMARY KEY, N CHARACTER(128) DEFAULT USER, F REAL DEFAULT 1.5)
           CREATE TABLE C (K INTEGER REFERENCES P MATCH FULL ON DELETE CASCADE ON UPDATE SET NULL,
                           V NUMERIC(9, 2) DEFAULT NULL CHECK (V > 0),
                           UNIQUE (K, V),
                           CONSTRAINT D CHECK (K IN (SELECT K FROM P)) DEFERRABLE INITIALLY DEFERRED)
           CREATE VIEW W (K) AS SELECT K FROM C WHERE V > 1 WITH CHECK OPTION
           CREATE VIEW G (K, N) AS SELECT K, COUNT(*) FROM C GROUP BY K
           GRANT SELECT, UPDATE (V) ON C TO B WITH GRANT OPTION
           GRANT REFERENCES (K) ON P TO PUBLIC
           CREATE SEQUENCE Q AS SMALLINT START WITH 5 INCREMENT BY -2 MINVALUE -9 MAXVALUE 9 CYCLE
           GRANT USAGE ON SEQUENCE Q TO B
           CREATE FUNCTION TOP (X NUMERIC(9, 2)) RETURNS INTEGER SPECIFIC TOP_ONE
             DETERMINISTIC READS SQL DATA RETURNS NULL ON NULL INPUT RETURN (SELECT MAX(K) FROM C WHERE V > X)
           CREATE PROCEDURE PUT (IN K INTEGER, OUT N INTEGER, INOUT M INTEGER) MODIFIES SQL DATA
             INSERT INTO P (K) VALUES (K)
           GRANT EXECUTE ON FUNCTION TOP TO B WITH GRANT OPTION
           CREATE PROPERTY GRAPH N VERTEX TABLES (P PROPERTIES (K, N AS WHO))
             EDGE TABLES (C KEY (K, V) UNDIRECTED SOURCE KEY (K) REFERENCES P DESTINATION P
               LABEL PAID PROPERTIES (V * 2 AS TWICE, TOP(V) AS T)) OPTIONS (TRUSTED MODE) WITH INVOKER RIGHTS
           GRANT SELECT ON PROPERTY GRAPH N TO B WITH GRANT OPTION",
    )
    .unwrap();
    let a = db.session("A");
    let mut drawn = a.open_cursor("SELECT NEXT VALUE FOR Q FROM (VALUES (0)) AS X (Z)").unwrap();
    assert!(drawn.fetch().unwrap().is_some());
    db.create_index("C_V", "A.C", &["V", "K"], "hash").unwrap();
    db.set_setting("MEMORY.WORK_BYTES", &Value::Exact(crate::value::Decimal::new(1 << 20, 0))).unwrap();
    db.create_user("ANN", &[0, 255, 7]).unwrap();
    db.create_user("bob", &[]).unwrap();
    db.set_owner("ANN").unwrap();
    let snapshot = Snapshot::of(&db.snapshot().unwrap()).unwrap();
    assert!(!snapshot.tables.is_empty() && snapshot.views.len() == 2 && snapshot.privileges.len() >= 2);
    assert_eq!(
        snapshot.graphs.iter().map(|g| (g.elements.len(), g.select.len(), g.horizon.routines.clone())).collect::<Vec<_>>(),
        [(2, 1, Some(vec![QualifiedName { auth: "A".into(), ident: "TOP_ONE".into() }]))]
    );
    assert_eq!(snapshot.routines.iter().map(|r| r.execute.len()).collect::<Vec<_>>(), [2, 1]);
    assert_eq!((snapshot.users.len(), snapshot.owner.as_deref()), (2, Some("ANN")));
    let q = QualifiedName { auth: "A".into(), ident: "Q".into() };
    // The sequence generator's epoch, then the two routines' orders of
    // creation (RULES.md D3410).
    assert_eq!((snapshot.sequences.len(), snapshot.counters.clone(), snapshot.epochs), (1, vec![(q, 1, 3)], 3));
    let mut bytes = Vec::new();
    snapshot.put(&mut bytes);
    let mut r = Reader::new(&bytes, "snapshot");
    let again = Snapshot::get(&mut r).unwrap();
    r.finish().unwrap();
    assert_eq!(format!("{again:?}"), format!("{snapshot:?}"));
    assert!(Snapshot::get(&mut Reader::new(&bytes[..bytes.len() - 1], "snapshot")).is_err(), "cut short");
}

/// Verifies: [DESIGN] RULES.md D3412, an image written before the orders
/// of creation were drawn from the counter of epochs. Its routines' orders
/// may lie past the epochs it records, and installing it moves the counter
/// past them, so a routine made after is never given one of them.
#[test]
fn an_older_image_moves_the_counter_past_its_orders_of_creation() {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE FUNCTION F () RETURNS INTEGER CONTAINS SQL RETURN 1
           CREATE FUNCTION G () RETURNS INTEGER CONTAINS SQL RETURN 2
           CREATE PROCEDURE P () CONTAINS SQL BEGIN END",
    )
    .unwrap();
    let mut snapshot = Snapshot::of(&db.snapshot().unwrap()).unwrap();
    let created = snapshot.routines.iter().map(|r| r.created).max().unwrap();
    assert!(created >= 3, "{created}");
    snapshot.epochs = 0;
    let opened = Database::new();
    opened.change(|st| st.install_counters(&snapshot)).unwrap();
    assert!(opened.snapshot().unwrap().sequences.epoch().unwrap() > created);
}
