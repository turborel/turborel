//! A user's default role in a replica group (RULES.md D2602, D2603). It
//! is set on the primary and reaches every member, whose sessions of the
//! user begin with it; a backup promoted keeps it and changes it; a member
//! opened again from its files follows the change.

use turborel::db::Database;
use turborel::error::Code;
use turborel_test_support::database::rows;

use crate::common::Scratch;
use crate::replication::{Node, eventually, on_primary, ports, start};

/// The user B's CURRENT_ROLE as a session of it on `db` begins, as text.
fn role_of_b(db: &Database) -> Option<String> {
    let s = db.session("B");
    let shown = rows(&s, "VALUES (CURRENT_ROLE)").ok()?.concat();
    s.commit().ok()?;
    Some(shown)
}

/// Owner OWNER, user B, role R granted to B, and B's default role R, made
/// on the primary `db` where each is not yet.
fn defaulted(db: &Database) -> Result<(), Code> {
    if db.owner().map_err(|e| e.code)?.is_none() {
        db.create_user("OWNER", b"x").map_err(|e| e.code)?;
        db.set_owner("OWNER").map_err(|e| e.code)?;
    }
    if !db.is_user("B").map_err(|e| e.code)? {
        db.create_user("B", b"x").map_err(|e| e.code)?;
    }
    if !db.is_role("R").map_err(|e| e.code)? {
        let s = db.session("OWNER");
        s.run("CREATE ROLE R").map_err(|e| e.code)?;
        s.run("GRANT R TO B").map_err(|e| e.code)?;
        s.commit().map_err(|e| e.code)?;
    }
    db.set_default_role("B", Some("R")).map_err(|e| e.code)
}

/// Verifies: [EXTENSION] RULES.md D2602, D2603. A default role set on the
/// primary reaches every member, and B's sessions there begin with it. The
/// primary stopped, the backup promoted keeps it, B's sessions there begin
/// with it, and it takes NO DEFAULT ROLE, which the member opened again
/// from its files then holds.
#[test]
fn a_default_role_reaches_every_member_and_survives_promotion() {
    let scratch = Scratch::new("replicated-roles");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let ports = ports(3);
    let mut nodes: Vec<Node> = (1..=3).map(|me| start(&scratch, (me, &ports), None, &runtime, true)).collect();
    let first = on_primary(&nodes, defaulted);
    let me = usize::try_from(first.replica.transport().me().0).unwrap() - 1;
    for node in &nodes {
        assert!(eventually(|| node.db.default_role("B").ok().flatten().as_deref() == Some("R")), "{:?}", node.kept.all());
        assert!(eventually(|| role_of_b(&node.db).as_deref() == Some("R")), "B's session begins with R on each member");
    }
    nodes.remove(me).stop();
    assert!(eventually(|| nodes.iter().any(Node::serves)), "a backup serves the next view");
    let promoted = on_primary(&nodes, |db| {
        assert_eq!(db.default_role("B").map_err(|e| e.code)?.as_deref(), Some("R"), "kept by the one promoted");
        Ok(())
    });
    assert!(eventually(|| role_of_b(&promoted.db).as_deref() == Some("R")), "B's session begins with R on the one promoted");
    let serving = on_primary(&nodes, |db| db.set_default_role("B", None).map_err(|e| e.code));
    assert_eq!(serving.db.default_role("B").unwrap(), None);
    let again = start(&scratch, (u32::try_from(me).unwrap() + 1, &ports), None, &runtime, false);
    assert!(
        eventually(|| again.db.default_role("B").ok() == Some(None) && role_of_b(&again.db).as_deref() == Some("NULL")),
        "{:?}",
        again.kept.all()
    );
    again.stop();
    for node in nodes {
        node.stop();
    }
}
