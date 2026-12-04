//! Privileges on a schema's future tables, and on every schema's, in a
//! replica group (RULES.md D3030, D3033, D3036, D3250, D3256). A grant on the primary reaches every member, and
//! so does each table created after it, the grantee's on each. A member
//! opened again from its files holds a table created while it was
//! stopped, granted, and the revoke made meanwhile.

use turborel::db::Database;
use turborel::error::Code;
use turborel_test_support::database::rows;

use crate::common::Scratch;
use crate::replication::{Node, eventually, on_primary, ports, start};

/// `statements`, run as `auth` on `db` and committed.
fn committed(db: &Database, auth: &str, statements: &[&str]) -> Result<(), Code> {
    let s = db.session(auth);
    for sql in statements {
        s.run(sql).map_err(|e| e.code)?;
    }
    s.commit().map_err(|e| e.code)
}

/// What C reads of `table` on `db`, none if it may not.
fn read_by_c(db: &Database, table: &str) -> Option<Vec<String>> {
    let s = db.session("C");
    let read = rows(&s, &format!("SELECT K FROM {table}")).ok();
    s.rollback().ok()?;
    read
}

/// User C, schema A, and A's grant of SELECT on its future tables to C,
/// made on the primary `db` where each is not yet; then table A.U, with
/// one row.
fn granted(db: &Database) -> Result<(), Code> {
    if !db.is_user("C").map_err(|e| e.code)? {
        db.create_user("C", b"x").map_err(|e| e.code)?;
    }
    let schemas = rows(&db.session("A"), "SELECT SCHEMA_NAME FROM INFORMATION_SCHEMA.SCHEMATA WHERE SCHEMA_NAME = 'A'")?;
    if schemas.is_empty() {
        db.schema("CREATE SCHEMA AUTHORIZATION A").map_err(|e| e.code)?;
    }
    let shown = rows(&db.session("A"), "SELECT GRANTEE FROM INFORMATION_SCHEMA.FUTURE_PRIVILEGES")?;
    if shown.is_empty() {
        committed(db, "A", &["GRANT SELECT ON FUTURE TABLES IN SCHEMA A TO C"])?;
    }
    if read_by_c(db, "A.U").is_none() {
        committed(db, "A", &["CREATE TABLE U (K INTEGER)", "INSERT INTO U VALUES (1)"])?;
    }
    Ok(())
}

/// Verifies: [EXTENSION] RULES.md D3030, D3033, D3036. On a group of three
/// nodes, A grants SELECT on its schema's future tables to C on the
/// primary and creates table U; each member lets C read U. A backup is
/// stopped, and meanwhile A creates W, revokes the grant, and creates X.
/// Opened again from its files, the member lets C read W, and not X.
#[test]
fn future_tables_are_the_grantees_on_every_member() {
    let scratch = Scratch::new("future-privileges-replicas");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let ports = ports(3);
    let mut nodes: Vec<Node> = (1..=3).map(|me| start(&scratch, (me, &ports), None, &runtime, true)).collect();
    on_primary(&nodes, granted);
    let one = Some(vec!["1".to_owned()]);
    for node in &nodes {
        assert!(eventually(|| read_by_c(&node.db, "A.U") == one), "{:?}", node.kept.all());
    }
    let backup = nodes.iter().position(|n| !n.serves()).unwrap();
    let me = nodes[backup].replica.transport().me().0;
    nodes.remove(backup).stop();
    on_primary(&nodes, |db| {
        if read_by_c(db, "A.W").is_none() {
            committed(db, "A", &["CREATE TABLE W (K INTEGER)", "INSERT INTO W VALUES (2)"])?;
        }
        committed(db, "A", &["REVOKE SELECT ON FUTURE TABLES IN SCHEMA A FROM C RESTRICT", "CREATE TABLE X (K INTEGER)"])
    });
    let again = start(&scratch, (me, &ports), None, &runtime, false);
    let held = || read_by_c(&again.db, "A.W") == Some(vec!["2".to_owned()]) && rows(&again.db.session("A"), "SELECT K FROM X").is_ok();
    assert!(eventually(held), "{:?}", again.kept.all());
    assert_eq!(read_by_c(&again.db, "A.X"), None, "X came after the revoke");
    again.stop();
    for node in nodes {
        node.stop();
    }
}

/// Users OWNER, who owns the database, and C, OWNER's grant of SELECT on
/// every schema's future tables to C, then schema D, made after it, and
/// table D.U with one row, each made on the primary `db` where not yet.
fn granted_wide(db: &Database) -> Result<(), Code> {
    for user in ["OWNER", "C"] {
        if !db.is_user(user).map_err(|e| e.code)? {
            db.create_user(user, b"x").map_err(|e| e.code)?;
        }
    }
    if rows(&db.session("OWNER"), "SELECT GRANTEE FROM INFORMATION_SCHEMA.FUTURE_PRIVILEGES")?.is_empty() {
        committed(db, "OWNER", &["GRANT SELECT ON FUTURE TABLES IN ALL SCHEMAS TO C"])?;
    }
    if rows(&db.session("D"), "SELECT SCHEMA_NAME FROM INFORMATION_SCHEMA.SCHEMATA WHERE SCHEMA_NAME = 'D'")?.is_empty() {
        db.schema("CREATE SCHEMA AUTHORIZATION D").map_err(|e| e.code)?;
    }
    if read_by_c(db, "D.U").is_none() {
        committed(db, "D", &["CREATE TABLE U (K INTEGER)", "INSERT INTO U VALUES (1)"])?;
    }
    Ok(())
}

/// Verifies: [EXTENSION] RULES.md D3250, D3252, D3255, D3256. On a group
/// of three nodes, the owner grants SELECT on every schema's future tables
/// to C on the primary, and then schema D is made and D.U created there;
/// each member lets C read U. A backup is stopped, and meanwhile schema E
/// is made and E.W created, the grant revoked, and E.X created. Opened
/// again from its files, the member lets C read W, and not X.
#[test]
fn every_schemas_future_tables_are_the_grantees_on_every_member() {
    let scratch = Scratch::new("wide-future-privileges-replicas");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let ports = ports(3);
    let mut nodes: Vec<Node> = (1..=3).map(|me| start(&scratch, (me, &ports), None, &runtime, true)).collect();
    on_primary(&nodes, granted_wide);
    let one = Some(vec!["1".to_owned()]);
    for node in &nodes {
        assert!(eventually(|| read_by_c(&node.db, "D.U") == one), "{:?}", node.kept.all());
    }
    let backup = nodes.iter().position(|n| !n.serves()).unwrap();
    let me = nodes[backup].replica.transport().me().0;
    nodes.remove(backup).stop();
    on_primary(&nodes, |db| {
        if rows(&db.session("E"), "SELECT SCHEMA_NAME FROM INFORMATION_SCHEMA.SCHEMATA WHERE SCHEMA_NAME = 'E'")?.is_empty() {
            db.schema("CREATE SCHEMA AUTHORIZATION E").map_err(|e| e.code)?;
        }
        if read_by_c(db, "E.W").is_none() {
            committed(db, "E", &["CREATE TABLE W (K INTEGER)", "INSERT INTO W VALUES (2)"])?;
        }
        committed(db, "OWNER", &["REVOKE SELECT ON FUTURE TABLES IN ALL SCHEMAS FROM C RESTRICT"])?;
        if rows(&db.session("E"), "SELECT K FROM X").is_err() {
            committed(db, "E", &["CREATE TABLE X (K INTEGER)"])?;
        }
        Ok(())
    });
    let again = start(&scratch, (me, &ports), None, &runtime, false);
    let held = || read_by_c(&again.db, "E.W") == Some(vec!["2".to_owned()]) && rows(&again.db.session("E"), "SELECT K FROM X").is_ok();
    assert!(eventually(held), "{:?}", again.kept.all());
    assert_eq!(read_by_c(&again.db, "E.X"), None, "X came after the revoke");
    again.stop();
    for node in nodes {
        node.stop();
    }
}
