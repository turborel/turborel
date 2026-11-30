//! Privileges [X3.135-1986 §4.15, §6.6]. What a `<privilege definition>`
//! grants, who may grant what, and the statements that need them
//! [§5.24 SR1, §5.25 SR1, §8.4 SR1, §8.5 SR1, §8.7 SR1, §8.11 SR1, §8.12
//! SR1].

use turborel::db::{Completion, Database};
use turborel::error::{Code, SqlState};
use turborel::params::Params;
use turborel::value::{DataType, Value};

use crate::common::{code, exec, rows, setup};
use turborel::value::Spelled;

/// `setup`, and schema B, whose table P grants APP SELECT; INSERT and
/// UPDATE of V, grantable; and PUBLIC DELETE, grantable, which makes it
/// grantable by anyone [ISO/IEC 9075:1992 §10.3 GR2, §11.37 SR7a ii].
/// G holds SELECT, and
/// INSERT and UPDATE of V with the grant option. Z has a table of its own.
fn granted() -> Database {
    let db = setup();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION B
           CREATE TABLE P (K INTEGER NOT NULL UNIQUE, V INTEGER, W INTEGER)
           GRANT SELECT ON P TO APP, G
           GRANT INSERT, UPDATE (V) ON P TO APP, G WITH GRANT OPTION
           GRANT DELETE ON P TO PUBLIC WITH GRANT OPTION",
    )
    .unwrap();
    db.session("B").run("INSERT INTO P VALUES (1, 10, 100)").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION Z CREATE TABLE ZT (X INTEGER)").unwrap();
    db.session("Z").run("INSERT INTO ZT VALUES (1)").unwrap();
    db
}

/// Verifies: [X3.135-1986 §6.6 SR3b] the owner of a table holds every
/// privilege on it; anyone else those granted to it or to PUBLIC; each
/// statement needs the privilege its SR1 names, as SELECT on each table read,
/// in a subquery too [§5.24 SR1, §5.25 SR1], INSERT [§8.7 SR1], DELETE
/// [§8.5 SR1, §8.4 SR1], UPDATE on each object column [§8.12 SR1, §8.11
/// SR1].
#[test]
fn statements_need_their_privileges_6_6() {
    let db = granted();
    let app = db.session("APP");
    assert_eq!(rows(&app, "SELECT K, V FROM B.P"), Ok(vec!["1,10".into()]));
    assert_eq!(exec(&app, "INSERT INTO B.P (K, V) VALUES (2, 20)"), Ok(Completion::Success));
    assert_eq!(exec(&app, "UPDATE B.P SET V = V + 1 WHERE K = 2"), Ok(Completion::Success));
    assert_eq!(exec(&app, "UPDATE B.P SET W = 1 WHERE K = 2"), Err(Code::Privilege), "UPDATE of V only");
    assert_eq!(exec(&app, "UPDATE B.P SET V = 1, W = 1"), Err(Code::Privilege));
    assert_eq!(exec(&app, "DELETE FROM B.P WHERE K = 2"), Ok(Completion::Success), "PUBLIC");
    assert_eq!(exec(&app, "INSERT INTO T (ID) SELECT K + 10 FROM B.P"), Ok(Completion::Success));

    let z = db.session("Z");
    assert_eq!(code(&z, "SELECT K FROM B.P"), Code::Privilege);
    assert_eq!(code(&z, "SELECT X FROM ZT WHERE EXISTS (SELECT * FROM B.P)"), Code::Privilege, "§5.24 SR1");
    assert_eq!(exec(&z, "INSERT INTO B.P VALUES (3, 3, 3)"), Err(Code::Privilege));
    assert_eq!(exec(&z, "INSERT INTO ZT SELECT K FROM B.P"), Err(Code::Privilege));
    assert_eq!(exec(&z, "UPDATE B.P SET V = 0"), Err(Code::Privilege));
    assert_eq!(exec(&z, "DELETE FROM ZT WHERE X IN (SELECT K FROM B.P)"), Err(Code::Privilege));
    assert_eq!(exec(&z, "DELETE FROM B.P WHERE K = 99"), Ok(Completion::NoData), "PUBLIC");
    assert_eq!(code(&db.session("APP"), "SELECT X FROM Z.ZT"), Code::Privilege, "nothing granted");

    let owner = db.session("B");
    assert_eq!(exec(&owner, "UPDATE P SET W = 0"), Ok(Completion::Success));
    assert_eq!(rows(&owner, "SELECT K, V, W FROM P"), Ok(vec!["1,10,0".into()]));
}

/// Verifies: [X3.135-1986 §8.11 SR1, §8.4 SR1] a positioned UPDATE needs
/// UPDATE on each object column, and a positioned DELETE needs DELETE,
/// whatever the cursor could read.
#[test]
fn positioned_changes_need_their_privileges_8_11_8_4() {
    let db = granted();
    let s = db.session("APP");
    let mut p = Params::new().declare("K_OUT", DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Numeric }, Value::Null);
    s.declare_cursor("DECLARE C CURSOR FOR SELECT K FROM B.P").unwrap();
    s.execute("OPEN C", &mut p).unwrap();
    s.execute("FETCH C INTO K_OUT", &mut p).unwrap();
    assert_eq!(s.execute("UPDATE B.P SET W = 5 WHERE CURRENT OF C", &mut p).unwrap_err().code, Code::Privilege);
    s.execute("UPDATE B.P SET V = 5 WHERE CURRENT OF C", &mut p).unwrap();
    s.execute("DELETE FROM B.P WHERE CURRENT OF C", &mut p).unwrap();
    assert_eq!(rows(&s, "SELECT K FROM B.P"), Ok(vec![]));
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §11.36 SR3, AR1, GR14, GR15,
/// §10.3 SR5, GR2]; [X3.135-1986 §4.15] a grant gives only privileges its
/// grantor holds WITH GRANT OPTION, by name or as PUBLIC's, where SQL-86
/// took only those by name [§6.6 SR3b ii]; it completes with a warning,
/// "privilege not granted", for each it names but cannot give, or for ALL
/// PRIVILEGES when it gives none; a grantor that holds nothing on the
/// table is refused. In a `<schema>` too, which SQL-86 refused instead
/// [X3.135-1986 §6.6 SR5].
#[test]
fn only_held_grantable_privileges_are_granted_11_36() {
    let db = granted();
    let warned = Ok(Completion::Warning(SqlState::PRIVILEGE_NOT_GRANTED));
    let schema = |sql: &str| db.schema(sql).map_err(|e| e.code);
    assert_eq!(schema("CREATE SCHEMA AUTHORIZATION G GRANT SELECT, INSERT ON B.P TO H"), warned, "SELECT is not grantable");
    let g = db.session("G");
    assert_eq!(exec(&g, "GRANT DELETE ON B.P TO H"), Ok(Completion::Success), "PUBLIC's option is everyone's");
    assert_eq!(exec(&g, "GRANT UPDATE ON B.P TO H"), warned, "UPDATE (V) only");
    assert_eq!(exec(&g, "GRANT SELECT ON Z.ZT TO H"), Err(Code::Privilege), "AR1: nothing held");
    assert_eq!(exec(&g, "GRANT ALL PRIVILEGES ON B.P TO H2"), Ok(Completion::Success), "§10.3 SR5: all it can give");
    g.commit().unwrap();
    let z = db.session("Z");
    assert_eq!(exec(&z, "GRANT DELETE, INSERT ON B.P TO H"), warned, "PUBLIC's DELETE only");
    z.rollback().unwrap();
    let h = db.session("H");
    assert_eq!(exec(&h, "INSERT INTO B.P VALUES (7, 7, 7)"), Ok(Completion::Success));
    // [§8.12 SR1] UPDATE of the object columns is all it needs, as the WHERE
    // clause's columns need no SELECT.
    assert_eq!(exec(&h, "UPDATE B.P SET V = 8 WHERE K = 7"), Ok(Completion::Success));
    assert_eq!(code(&h, "SELECT K FROM B.P"), Code::Privilege);
    assert_eq!(exec(&h, "DELETE FROM B.P WHERE K = 99"), Ok(Completion::NoData), "PUBLIC's, and G's");
    h.commit().unwrap();
    let h2 = db.session("H2");
    assert_eq!(exec(&h2, "UPDATE B.P SET V = 9 WHERE K = 1"), Ok(Completion::Success));
    assert_eq!(exec(&h2, "UPDATE B.P SET W = 9 WHERE K = 1"), Err(Code::Privilege));
}

/// Verifies: [X3.135-1986 §6.6 SR1, SR2, SR4] the table of a grant exists,
/// in the schema or before it; a `<grant column list>` names its columns;
/// UPDATE without one is every column, and ALL PRIVILEGES every privilege
/// the grantor holds; the `<privilege definition>` follows its Format.
/// [ISO/IEC 9075:1992 §11.36 AR1] One who holds nothing on the table is
/// refused.
#[test]
fn privilege_definitions_6_6() {
    let db = setup();
    let fails = |sql: &str| db.schema(sql).map(drop).map_err(|e| e.code);
    assert_eq!(fails("CREATE SCHEMA AUTHORIZATION E GRANT SELECT ON NOPE TO APP"), Err(Code::SyntaxRule), "§5.4 SR5");
    assert_eq!(fails("CREATE SCHEMA AUTHORIZATION E CREATE TABLE Q (X INT) GRANT UPDATE (Y) ON Q TO APP"), Err(Code::SyntaxRule));
    assert_eq!(fails("CREATE SCHEMA AUTHORIZATION E CREATE TABLE Q (X INT) GRANT SELECT ON Q TO APP WITH OPTION"), Err(Code::Syntax));
    assert_eq!(fails("CREATE SCHEMA AUTHORIZATION E CREATE TABLE Q (X INT) GRANT ON Q TO APP"), Err(Code::Syntax));
    assert_eq!(fails("CREATE SCHEMA AUTHORIZATION E CREATE TABLE Q (X INT) GRANT ALL ON Q TO APP"), Err(Code::Syntax));
    assert_eq!(fails("CREATE SCHEMA AUTHORIZATION E CREATE TABLE Q (X INT) GRANT SELECT ON Q TO PUBLIC, "), Err(Code::Syntax));
    db.schema("CREATE SCHEMA AUTHORIZATION E GRANT ALL PRIVILEGES ON Q TO APP CREATE TABLE Q (X INT) GRANT UPDATE ON Q TO F").unwrap();
    let app = db.session("APP");
    assert_eq!(exec(&app, "INSERT INTO E.Q VALUES (1)"), Ok(Completion::Success));
    assert_eq!(exec(&app, "UPDATE E.Q SET X = 2"), Ok(Completion::Success));
    assert_eq!(exec(&app, "DELETE FROM E.Q"), Ok(Completion::Success));
    assert_eq!(rows(&app, "SELECT X FROM E.Q"), Ok(vec![]));
    assert_eq!(exec(&db.session("F"), "UPDATE E.Q SET X = 3"), Ok(Completion::NoData));
    assert_eq!(fails("CREATE SCHEMA AUTHORIZATION APP2 GRANT SELECT ON E.Q TO E"), Err(Code::Privilege), "APP2 holds nothing");
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §10.3 GR4, §13.8 AR1, §11.11
/// GR3] INSERT may be granted on columns. An INSERT then names those alone,
/// listed or implicit, else is refused (SQLCODE -104); the Information
/// Schema gives it per column; INSERT granted on the table extends to a
/// column added later, INSERT on columns does not; it is revoked as
/// granted.
#[test]
fn insert_on_columns_10_3() {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION O
           CREATE TABLE T (A INTEGER, B INTEGER)
           GRANT INSERT (A) ON T TO P
           GRANT INSERT ON T TO Q",
    )
    .unwrap();
    let p = db.session("P");
    p.run("INSERT INTO O.T (A) VALUES (1)").unwrap();
    assert_eq!(exec(&p, "INSERT INTO O.T (A, B) VALUES (1, 2)").err(), Some(Code::Privilege), "B not granted");
    assert_eq!(exec(&p, "INSERT INTO O.T VALUES (1, 2)").err(), Some(Code::Privilege), "every column, implicit");
    p.commit().unwrap();
    let privileges = "SELECT COLUMN_NAME FROM INFORMATION_SCHEMA.COLUMN_PRIVILEGES WHERE GRANTEE = 'P' AND PRIVILEGE_TYPE = 'INSERT'";
    assert_eq!(rows(&p, privileges).map(|r| r.iter().map(|c| c.trim_end().to_owned()).collect::<Vec<_>>()), Ok(vec!["A".to_owned()]));
    let o = db.session("O");
    o.run("ALTER TABLE T ADD COLUMN C INTEGER").unwrap();
    o.commit().unwrap();
    db.session("Q").run("INSERT INTO O.T (C) VALUES (3)").unwrap();
    assert_eq!(exec(&p, "INSERT INTO O.T (C) VALUES (3)").err(), Some(Code::Privilege), "not P's");
    o.run("REVOKE INSERT (A) ON T FROM P RESTRICT").unwrap();
    o.commit().unwrap();
    assert_eq!(exec(&p, "INSERT INTO O.T (A) VALUES (1)").err(), Some(Code::Privilege), "revoked");
    assert_eq!(code(&p, "SELECT A FROM O.T"), Code::Privilege);
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §11.19 GR6b; §11.9 AR1;
/// §11.34 AR2] a view's owner holds REFERENCES on each column of it drawn
/// only from columns it holds REFERENCES on, so a CHECK or an assertion
/// reads the view; grantable only if those are; and on a view of a
/// derived table, whose underlying columns are those its query references
/// [§7.3 SR2, §7.9 SR5]. In a `<schema definition>`, a CHECK reads a view
/// it defines [§11.1 GR3].
#[test]
fn references_on_a_view_11_19() {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE T (K INTEGER, N INTEGER)
           CREATE VIEW V AS SELECT K, N + 1 AS M FROM T
           CREATE VIEW X AS SELECT K FROM (SELECT K FROM T) AS D
           CREATE TABLE U (K INTEGER CHECK (K IN (SELECT K FROM V)))
           GRANT SELECT, REFERENCES (K) ON T TO B",
    )
    .unwrap();
    let a = db.session("A");
    a.run("INSERT INTO T VALUES (1, 1)").unwrap();
    a.run("INSERT INTO U VALUES (1)").unwrap();
    assert_eq!(exec(&a, "INSERT INTO U VALUES (2)").err(), Some(Code::Constraint), "the CHECK reads V");
    a.run("CREATE ASSERTION SMALL CHECK (NOT EXISTS (SELECT * FROM V WHERE M > 9))").unwrap();
    assert_eq!(exec(&a, "INSERT INTO T VALUES (9, 9)").err(), Some(Code::Constraint), "SMALL reads V");
    a.run("CREATE ASSERTION OF_X CHECK (NOT EXISTS (SELECT * FROM X WHERE K > 99))").unwrap();
    a.commit().unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION B CREATE VIEW W AS SELECT K, N FROM A.T").unwrap();
    let b = db.session("B");
    b.run("CREATE TABLE BT (J INTEGER CHECK (J IN (SELECT K FROM W)))").unwrap();
    assert_eq!(exec(&b, "CREATE TABLE BU (J INTEGER CHECK (J IN (SELECT N FROM W)))").err(), Some(Code::Privilege), "not of N");
    let granted = exec(&b, "GRANT REFERENCES (K) ON W TO C");
    assert_eq!(granted, Ok(Completion::Warning(SqlState::PRIVILEGE_NOT_GRANTED)), "not grantable");
    b.commit().unwrap();
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §11.9 AR1, §11.21, §11.34
/// AR2]. A constraint's condition needs REFERENCES on each column it names
/// of each table it reads [AR1a]; where it names no column at all, on one
/// column at least of each [AR1b]. A table it reads but names no column
/// of needs none while it names a column of another; VALUE, in a domain
/// constraint, names none.
#[test]
fn a_constraint_needs_references_on_what_it_names_11_9() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION B CREATE TABLE U (K INTEGER, N INTEGER)").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION A").unwrap();
    let (a, b) = (db.session("A"), db.session("B"));
    for (sql, why) in [
        ("CREATE TABLE T (X INTEGER, CHECK (EXISTS (SELECT * FROM B.U)))", "AR1b: no column named"),
        ("CREATE TABLE T (X INTEGER, CHECK (X IN (SELECT K FROM B.U)))", "AR1a: K named"),
        ("CREATE ASSERTION NONE_IN_U CHECK (NOT EXISTS (SELECT * FROM B.U))", "AR1b, of an assertion"),
        ("CREATE DOMAIN D AS INTEGER CHECK (VALUE > 0 OR EXISTS (SELECT * FROM B.U))", "AR1b: VALUE is no column"),
    ] {
        assert_eq!(exec(&a, sql).err(), Some(Code::Privilege), "{why}");
        a.rollback().unwrap();
    }
    a.run("CREATE TABLE T (X INTEGER, CHECK (X > 0 OR EXISTS (SELECT * FROM B.U)))").unwrap();
    a.commit().unwrap();
    b.run("GRANT REFERENCES (N) ON U TO A").unwrap();
    b.commit().unwrap();
    a.run("CREATE TABLE W (X INTEGER, CHECK (EXISTS (SELECT * FROM B.U)))").unwrap();
    a.run("CREATE ASSERTION NONE_IN_U CHECK (NOT EXISTS (SELECT * FROM B.U))").unwrap();
    a.run("CREATE DOMAIN D AS INTEGER CHECK (VALUE > 0 OR EXISTS (SELECT * FROM B.U))").unwrap();
    assert_eq!(exec(&a, "CREATE TABLE Y (X INTEGER, CHECK (X IN (SELECT K FROM B.U)))").err(), Some(Code::Privilege), "not K");
    a.rollback().unwrap();
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §11.19 GR6b, §7.10 SR16a,
/// SR16d]. A view's columns of a set operation by position are drawn from
/// both operands' columns, so its owner holds REFERENCES on one only where
/// it holds it on both; those of a VALUES from none, so it holds REFERENCES
/// on them. Of a set operation with CORRESPONDING, each column is drawn
/// from the columns of its name of both operands [SR9a iv], not from
/// those it leaves out.
#[test]
fn references_on_a_view_of_a_set_operation_11_19() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER, N INTEGER) GRANT SELECT, REFERENCES (K) ON T TO B").unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION B
           CREATE TABLE P (K INTEGER)
           CREATE VIEW EACH AS SELECT K FROM P UNION SELECT K FROM A.T
           CREATE VIEW MIXED (K) AS SELECT K FROM P UNION ALL SELECT N FROM A.T
           CREATE VIEW LISTED (C) AS VALUES (1), (2)
           CREATE VIEW NAMED AS SELECT K FROM P UNION CORRESPONDING SELECT K, N FROM A.T
           CREATE VIEW RENAMED AS SELECT K FROM P UNION CORRESPONDING SELECT N AS K FROM A.T
           CREATE VIEW LISTED_BY AS SELECT K, N FROM A.T UNION CORRESPONDING BY (K) SELECT K, K AS N FROM P",
    )
    .unwrap();
    let b = db.session("B");
    for view in ["EACH", "LISTED", "NAMED", "LISTED_BY"] {
        let column = if view == "LISTED" { "C" } else { "K" };
        b.run(&format!("CREATE TABLE OF_{view} (J INTEGER CHECK (J IN (SELECT {column} FROM {view})))")).unwrap();
    }
    for view in ["MIXED", "RENAMED"] {
        let sql = format!("CREATE TABLE OF_{view} (J INTEGER CHECK (J IN (SELECT K FROM {view})))");
        assert_eq!(exec(&b, &sql).err(), Some(Code::Privilege), "{view}");
    }
    b.rollback().unwrap();
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §11.19 GR6b; §7.5 SR6d; §7.3
/// SR2; §7.9 SR5] a view's owner holds REFERENCES on a column of it whose
/// underlying columns it holds REFERENCES on. A common column of a NATURAL
/// or USING join is drawn from both its join columns; every column from
/// those a join condition, a WHERE clause or a derived table's query
/// references; a column of a derived table from what that query's column
/// is drawn from.
#[test]
fn references_on_a_view_of_joins_and_derived_tables_11_19() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER, N INTEGER) GRANT SELECT, REFERENCES (K) ON T TO B").unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION B
           CREATE TABLE P (K INTEGER, Q INTEGER)
           CREATE VIEW NATURALLY AS SELECT K, Q, N FROM P NATURAL JOIN A.T
           CREATE VIEW USED AS SELECT K FROM P JOIN A.T USING (K)
           CREATE VIEW JOINED AS SELECT P.K FROM P JOIN A.T ON P.Q = A.T.N
           CREATE VIEW FILTERED AS SELECT K FROM A.T WHERE N > 0
           CREATE VIEW DERIVED AS SELECT D.K FROM (SELECT K FROM A.T) AS D
           CREATE VIEW NARROWED AS SELECT D.K FROM (SELECT K FROM A.T WHERE N > 0) AS D
           CREATE VIEW UNITED AS SELECT D.K FROM (SELECT K FROM P UNION SELECT K FROM A.T) AS D
           CREATE VIEW VALUED AS SELECT D.K FROM (VALUES (1)) AS D (K)",
    )
    .unwrap();
    let b = db.session("B");
    let check = |view: &str, column: &str| {
        exec(&b, &format!("CREATE TABLE OF_{view}_{column} (J INTEGER CHECK (J IN (SELECT {column} FROM {view})))"))
    };
    for (view, column) in [("NATURALLY", "K"), ("NATURALLY", "Q"), ("USED", "K"), ("DERIVED", "K"), ("UNITED", "K"), ("VALUED", "K")] {
        assert!(check(view, column).is_ok(), "{view}.{column}");
    }
    for (view, column) in [("NATURALLY", "N"), ("JOINED", "K"), ("FILTERED", "K"), ("NARROWED", "K")] {
        assert_eq!(check(view, column).err(), Some(Code::Privilege), "{view}.{column}");
    }
    b.rollback().unwrap();
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §11.19 GR6b; §4.9] a view a
/// view reads is one of its leaf underlying tables, so its owner holds
/// REFERENCES on a column drawn from a column of that view it holds
/// REFERENCES on, though not on the base table's column below it.
#[test]
fn references_on_a_view_of_a_view_11_19() {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE T (K INTEGER, N INTEGER)
           CREATE VIEW AV AS SELECT K, N FROM T
           GRANT SELECT, REFERENCES (N) ON AV TO B",
    )
    .unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION B CREATE VIEW BV AS SELECT N, K FROM A.AV").unwrap();
    let b = db.session("B");
    b.run("CREATE TABLE OF_N (J INTEGER CHECK (J IN (SELECT N FROM BV)))").unwrap();
    assert_eq!(exec(&b, "CREATE TABLE OF_K (J INTEGER CHECK (J IN (SELECT K FROM BV)))").err(), Some(Code::Privilege), "K");
    b.rollback().unwrap();
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §11.36 GR3; §11.11 GR3;
/// §21.2.10] UPDATE granted on a table to a grantee holding UPDATE on one
/// of its columns with grant option is UPDATE on the table, as
/// TABLE_PRIVILEGES shows it, not grantable; and so UPDATE on a column
/// added later, not grantable, as the table's is.
#[test]
fn a_table_privilege_over_a_column_privilege_11_36() {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION O
           CREATE TABLE T (A INTEGER, B INTEGER)
           GRANT UPDATE (B) ON T TO P WITH GRANT OPTION
           GRANT UPDATE ON T TO P",
    )
    .unwrap();
    let p = db.session("P");
    let table = "SELECT PRIVILEGE_TYPE, IS_GRANTABLE FROM INFORMATION_SCHEMA.TABLE_PRIVILEGES WHERE GRANTEE = 'P'";
    let trimmed = |r: Vec<String>| r.into_iter().map(|c| c.replace(' ', "")).collect::<Vec<_>>();
    assert_eq!(rows(&p, table).map(trimmed), Ok(vec!["UPDATE,NO".to_owned()]));
    p.commit().unwrap();
    let o = db.session("O");
    o.run("ALTER TABLE T ADD COLUMN C INTEGER").unwrap();
    o.commit().unwrap();
    p.run("UPDATE O.T SET C = 1").unwrap();
    let columns = "SELECT COLUMN_NAME, IS_GRANTABLE FROM INFORMATION_SCHEMA.COLUMN_PRIVILEGES WHERE GRANTEE = 'P' ORDER BY 1";
    assert_eq!(rows(&p, columns).map(trimmed), Ok(vec!["A,NO".to_owned(), "B,YES".to_owned(), "C,NO".to_owned()]));
}

/// Verifies: [ISO/IEC 9075:1992 §11.36 AR1] a GRANT its user may not make
/// is refused before it locks the table it names. So the owner grants on
/// the table at once while the refused user's transaction is still open,
/// where it would be refused as locked, the database not waiting.
#[test]
fn a_refused_grant_holds_no_lock_of_its_table() {
    let db = granted();
    let b = db.session("B");
    let e = b.run("GRANT SELECT ON Z.ZT TO B").unwrap_err();
    assert_eq!(e.code, Code::Privilege, "{e}");
    let z = db.session("Z");
    assert_eq!(z.run("GRANT SELECT ON ZT TO B").unwrap(), Completion::Success);
    z.commit().unwrap();
    b.rollback().unwrap();
}
