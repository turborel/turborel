//! OPERATOR, MONITOR and BACKUP in a replica group (RULES.md D3000 to
//! D3006, D57). After one session of the owner's grants on the primary, a
//! holder of USER_ADMIN makes a monitoring user and a backup user, and a
//! holder of OPERATOR changes the storage limit and the client CA, each
//! the primary's own, and moves the primary, the owner never signing in
//! again. A revoke reaches every
//! member and refuses the holder's next statement. The holder turns the
//! group read only and back, every member following through the log,
//! across a failover and a member's restart (RULES.md D3350).

use turborel::db::Database;
use turborel::error::Code;
use turborel_server::settings::TLS_CLIENT_CA;
use turborel_test_support::database::rows;

use crate::common::Scratch;
use crate::replication::{Node, eventually, on_primary, ports, start};

/// The switch that holds the group read only.
const SWITCH: &str = "DATABASE.READ_ONLY";

/// Node `node`'s member number.
fn me(node: &Node) -> u32 {
    node.replica.transport().me().0
}

/// `sql` run and committed by `user` in `db`.
fn committed(db: &Database, user: &str, sql: &[&str]) -> Result<(), Code> {
    let s = db.session(user);
    for statement in sql {
        s.run(statement).map_err(|e| e.code)?;
    }
    s.commit().map_err(|e| e.code)
}

/// On the primary `db`, each where it is not yet: the owner OWNER, OPS
/// granted OPERATOR and BACKUP and ADM USER_ADMIN by the owner's one
/// session, and MON and BAK, which ADM makes and grants MONITOR and BACKUP.
fn provisioned(db: &Database) -> Result<(), Code> {
    if db.owner().map_err(|e| e.code)?.is_none() {
        db.create_user("OWNER", b"x").map_err(|e| e.code)?;
        db.set_owner("OWNER").map_err(|e| e.code)?;
    }
    for user in ["OPS", "ADM"] {
        if !db.is_user(user).map_err(|e| e.code)? {
            db.create_user(user, b"x").map_err(|e| e.code)?;
        }
    }
    if !db.holds_user_admin("ADM").map_err(|e| e.code)? {
        committed(db, "OWNER", &["GRANT OPERATOR, BACKUP TO ops", "GRANT USER_ADMIN TO adm"])?;
    }
    for user in ["MON", "BAK"] {
        if !db.is_user(user).map_err(|e| e.code)? {
            db.session("ADM").run(&format!("CREATE USER {user} CERTIFICATE")).map_err(|e| e.code)?;
        }
    }
    if !db.session("MON").may_monitor() {
        committed(db, "ADM", &["GRANT MONITOR TO mon", "GRANT BACKUP TO bak"])?;
    }
    Ok(())
}

/// Whether in `db` MON may monitor, and BAK and OPS see the archive's
/// status, as BACKUP's holders do.
fn provided(db: &Database) -> bool {
    let status = |user: &str| {
        let s = db.session(user);
        let seen = rows(&s, "SELECT COUNT(*) FROM INFORMATION_SCHEMA.ARCHIVE_STATUS").is_ok_and(|r| r == ["1"]);
        s.rollback().is_ok() && seen
    };
    db.session("MON").may_monitor() && status("BAK") && status("OPS")
}

/// Hands the primacy to member `to`, as OPS, from whichever node serves,
/// again while a hand-over is refused or its node is deposed first.
fn handed_by_ops(nodes: &[Node], to: u32) {
    let statement = format!("ALTER DATABASE REPLICATION PRIMARY TO {to}");
    assert!(
        eventually(|| {
            let Some(node) = nodes.iter().find(|n| n.serves()) else { return false };
            me(node) == to || node.db.session("OPS").run(&statement).is_ok()
        }),
        "the primacy was not handed to {to}: {:?}",
        nodes.iter().map(|n| n.kept.all()).collect::<Vec<_>>()
    );
}

/// Verifies: [EXTENSION] RULES.md D3000, D3001, D3002, D3003, D3006, D57,
/// D4103. On a group of three, MONITOR and BACKUP need no CREATE ROLE.
/// After one session of the owner's grants, ADM makes MON and BAK and
/// grants them MONITOR and BACKUP, and every member holds them. OPS,
/// granted OPERATOR and BACKUP and never the owner, sets the primary's
/// storage limit and client CA, and moves the primary to another member,
/// which then serves. The owner's revoke reaches every member, and OPS's
/// next SET DATABASE is refused (-104). The client CA is the node's, so
/// no other member took it from the log the revoke reached them by.
#[test]
fn a_group_is_run_without_the_owner() {
    let scratch = Scratch::new("operator-replicas");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let ports = ports(3);
    let nodes: Vec<Node> = (1..=3).map(|me| start(&scratch, (me, &ports), None, &runtime, true)).collect();
    for node in &nodes {
        turborel_server::settings::declare(&node.db).unwrap();
    }
    on_primary(&nodes, provisioned);
    for node in &nodes {
        assert!(eventually(|| provided(&node.db)), "{:?}", node.kept.all());
    }
    let first = on_primary(&nodes, |db| {
        let s = db.session("OPS");
        s.run("SET DATABASE STORAGE.MAX_BYTES = 1000000000").map_err(|e| e.code)?;
        s.run("SET DATABASE SERVER.TLS_CLIENT_CA = 'clients.pem'").map(drop).map_err(|e| e.code)
    });
    assert_eq!(first.db.setting("STORAGE.MAX_BYTES").unwrap().to_string(), "1000000000");
    assert_eq!(first.db.setting(TLS_CLIENT_CA).unwrap().to_string(), "clients.pem");
    let first_member = me(first);
    let to = me(first) % 3 + 1;
    handed_by_ops(&nodes, to);
    let member = nodes.iter().find(|n| me(n) == to).unwrap();
    assert!(eventually(|| member.serves()), "member {to} serves: {:?}", member.kept.all());
    on_primary(&nodes, |db| committed(db, "OWNER", &["REVOKE OPERATOR FROM ops CASCADE"]));
    let refused = |db: &Database| db.session("OPS").run("SET DATABASE STORAGE.MAX_BYTES = 0").err().map(|e| e.code);
    for node in &nodes {
        assert!(eventually(|| refused(&node.db) == Some(Code::Privilege)), "{:?}", node.kept.all());
    }
    for node in nodes.iter().filter(|n| me(n) != first_member) {
        assert_eq!(node.db.setting(TLS_CLIENT_CA).unwrap().to_string(), "", "member {} keeps its own", me(node));
    }
    for node in nodes {
        node.stop();
    }
}

/// Whether `db` holds DATABASE.READ_ONLY at `word`.
fn switched(db: &Database, word: &str) -> bool {
    db.setting(SWITCH).is_ok_and(|v| v.to_string() == word)
}

/// The SQLSTATE an INSERT of `k` into Y.T fails with on `db`, none if it
/// is committed.
fn insert(db: &Database, k: u32) -> Option<String> {
    let s = db.session("Y");
    let done = s.run(&format!("INSERT INTO T VALUES ({k})")).and_then(|_| s.commit());
    let state = done.err().map(|e| e.sqlstate().to_string());
    assert!(s.rollback().is_ok(), "rolled back");
    state
}

/// On the primary `db`, OPS's SET DATABASE of the switch to `word`.
fn switch_by_ops(db: &Database, word: &str) -> Result<(), Code> {
    db.session("OPS").run(&format!("SET DATABASE {SWITCH} = '{word}'")).map(drop).map_err(|e| e.code)
}

/// On the primary `db`, Y.T made where it is not yet.
fn table(db: &Database) -> Result<(), Code> {
    if rows(&db.session("Y"), "SELECT COUNT(*) FROM T").is_ok() {
        return Ok(());
    }
    db.schema("CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (K INTEGER)").map(drop).map_err(|e| e.code)
}

/// Verifies: [EXTENSION] RULES.md D3350, D3353, D1483. On a group of three,
/// OPS, holding OPERATOR and never the owner, turns DATABASE.READ_ONLY ON
/// at the primary, and every member follows through the log while the
/// primary refuses a change with 25006. MON, holding MONITOR and not
/// OPERATOR, is refused the switch (-104, 42000). The primary stopped, the
/// backup promoted is still read only. OPS turns the switch OFF there
/// while it holds, every member left follows, and the change is taken and
/// reaches each of them. The member stopped, started again from its files,
/// follows the switch OFF and holds the change too.
#[test]
fn a_holder_turns_a_group_read_only_and_back() {
    let scratch = Scratch::new("operator-read-only-group");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let ports = ports(3);
    let mut nodes: Vec<Node> = (1..=3).map(|me| start(&scratch, (me, &ports), None, &runtime, true)).collect();
    on_primary(&nodes, provisioned);
    on_primary(&nodes, table);
    on_primary(&nodes, |db| switch_by_ops(db, "ON"));
    for node in &nodes {
        assert!(eventually(|| switched(&node.db, "ON")), "{:?}", node.kept.all());
    }
    let read_only = |n: &Node| n.serves() && insert(&n.db, 1).as_deref() == Some("25006");
    assert!(eventually(|| nodes.iter().any(read_only)), "the primary refuses a change");
    let at = nodes.iter().position(Node::serves).unwrap();
    let first = me(&nodes[at]);
    let refused = nodes[at].db.session("MON").run(&format!("SET DATABASE {SWITCH} = 'OFF'")).unwrap_err();
    assert_eq!((refused.code, refused.sqlstate().to_string()), (Code::Privilege, "42000".to_owned()));
    nodes.remove(at).stop();
    assert!(eventually(|| nodes.iter().any(Node::serves)), "a backup serves the next view");
    assert!(eventually(|| nodes.iter().any(read_only)), "the backup promoted refuses a change");
    on_primary(&nodes, |db| switch_by_ops(db, "OFF"));
    for node in &nodes {
        assert!(eventually(|| switched(&node.db, "OFF")), "{:?}", node.kept.all());
    }
    assert!(eventually(|| nodes.iter().any(|n| n.serves() && insert(&n.db, 1).is_none())), "the change taken");
    for node in &nodes {
        assert!(eventually(|| node.rows("SELECT K FROM T") == Ok(vec!["1".into()])), "{:?}", node.kept.all());
    }
    let again = start(&scratch, (first, &ports), None, &runtime, false);
    assert!(eventually(|| switched(&again.db, "OFF") && again.rows("SELECT K FROM T") == Ok(vec!["1".into()])), "{:?}", again.kept.all());
    again.stop();
    for node in nodes {
        node.stop();
    }
}
