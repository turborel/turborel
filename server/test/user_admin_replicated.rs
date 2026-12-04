//! USER_ADMIN in a replica group (RULES.md D2741, D2743, D3063, D57). The
//! owner's grant on the primary reaches every member, and so does the user
//! a holder makes there and the owner's protection of a user. A member
//! opened again from its files holds them, and a revoke reaches it.

use turborel::db::Database;
use turborel::error::Code;

use crate::common::Scratch;
use crate::replication::{Node, eventually, on_primary, ports, start};

/// Owner OWNER, ADM granted USER_ADMIN, and SVC, which ADM makes, made on
/// the primary `db` where each is not yet.
fn managed(db: &Database) -> Result<(), Code> {
    if db.owner().map_err(|e| e.code)?.is_none() {
        db.create_user("OWNER", b"x").map_err(|e| e.code)?;
        db.set_owner("OWNER").map_err(|e| e.code)?;
    }
    if !db.is_user("ADM").map_err(|e| e.code)? {
        db.create_user("ADM", b"x").map_err(|e| e.code)?;
    }
    if !db.holds_user_admin("ADM").map_err(|e| e.code)? {
        let s = db.session("OWNER");
        s.run("GRANT USER_ADMIN TO adm").map_err(|e| e.code)?;
        s.commit().map_err(|e| e.code)?;
    }
    if !db.is_user("SVC").map_err(|e| e.code)? {
        db.session("ADM").run("CREATE USER svc CERTIFICATE").map_err(|e| e.code)?;
    }
    Ok(())
}

/// Whether `db` holds ADM as a holder of USER_ADMIN, and SVC as a user.
fn held(db: &Database) -> (bool, bool) {
    (db.holds_user_admin("ADM").unwrap_or(false), db.is_user("SVC").unwrap_or(false))
}

/// Verifies: [EXTENSION] RULES.md D2741, D2743, D57. On a group of three
/// nodes, the owner grants ADM USER_ADMIN on the primary, and ADM makes SVC
/// there. Each member holds both. A backup stopped meanwhile and opened
/// again from its files holds them, and the owner's revoke, made while it
/// was stopped, reaches it.
#[test]
fn every_member_keeps_the_holders_and_what_they_make() {
    let scratch = Scratch::new("user-admin-replicas");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let ports = ports(3);
    let mut nodes: Vec<Node> = (1..=3).map(|me| start(&scratch, (me, &ports), None, &runtime, true)).collect();
    on_primary(&nodes, managed);
    for node in &nodes {
        assert!(eventually(|| held(&node.db) == (true, true)), "{:?}", node.kept.all());
    }
    let backup = nodes.iter().position(|n| !n.serves()).unwrap();
    let me = nodes[backup].replica.transport().me().0;
    nodes.remove(backup).stop();
    on_primary(&nodes, |db| {
        let s = db.session("OWNER");
        s.run("REVOKE USER_ADMIN FROM adm CASCADE").map_err(|e| e.code)?;
        s.commit().map_err(|e| e.code)
    });
    let again = start(&scratch, (me, &ports), None, &runtime, false);
    assert!(eventually(|| held(&again.db) == (false, true)), "{:?}", again.kept.all());
    again.stop();
    for node in nodes {
        node.stop();
    }
}

/// Whether `db` holds SVC, protected, as a user.
fn protected(db: &Database) -> bool {
    db.is_protected("SVC").unwrap_or(false)
}

/// ADM's DROP USER of SVC on the primary `db`, refused (SQLSTATE 42T01)
/// where the owner protects SVC, else made. A view change between is
/// tried again (`on_primary`), and SVC dropped already by a try before it
/// is done.
fn adm_drops_svc(db: &Database, refused: bool) -> Result<(), Code> {
    if !refused && !db.is_user("SVC").map_err(|e| e.code)? {
        return Ok(());
    }
    let Err(e) = db.session("ADM").run("DROP USER svc") else {
        assert!(!refused, "SVC is protected");
        return Ok(());
    };
    if matches!(e.code, Code::TransactionState | Code::Connection) {
        return Err(e.code);
    }
    assert!(refused, "{e}");
    assert_eq!(e.sqlstate().as_str(), "42T01", "{e}");
    Ok(())
}

/// Verifies: [EXTENSION] RULES.md D3062, D3063, D57. On a group of three
/// nodes, the owner protects SVC on the primary, and each member holds it
/// protected. With the primary stopped, the member that serves next
/// refuses ADM SVC's drop (SQLSTATE 42T01). The member stopped, opened
/// again from its files, holds SVC protected. Protected no more on the
/// primary, SVC is dropped by ADM there, and every member holds that.
#[test]
fn the_owners_protection_holds_across_the_group() {
    let scratch = Scratch::new("user-protected-replicas");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let ports = ports(3);
    let mut nodes: Vec<Node> = (1..=3).map(|me| start(&scratch, (me, &ports), None, &runtime, true)).collect();
    on_primary(&nodes, managed);
    on_primary(&nodes, |db| db.session("OWNER").run("ALTER USER svc PROTECTED").map(drop).map_err(|e| e.code));
    for node in &nodes {
        assert!(eventually(|| protected(&node.db)), "{:?}", node.kept.all());
    }
    let primary = nodes.iter().position(Node::serves).unwrap();
    let me = nodes[primary].replica.transport().me().0;
    nodes.remove(primary).stop();
    on_primary(&nodes, |db| adm_drops_svc(db, true));
    let again = start(&scratch, (me, &ports), None, &runtime, false);
    assert!(eventually(|| protected(&again.db)), "{:?}", again.kept.all());
    nodes.push(again);
    on_primary(&nodes, |db| db.session("OWNER").run("ALTER USER svc NOT PROTECTED").map(drop).map_err(|e| e.code));
    on_primary(&nodes, |db| adm_drops_svc(db, false));
    for node in &nodes {
        assert!(eventually(|| !protected(&node.db) && held(&node.db) == (true, false)), "{:?}", node.kept.all());
    }
    for node in nodes {
        node.stop();
    }
}
