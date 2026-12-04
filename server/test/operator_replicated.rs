//! OPERATOR, MONITOR and BACKUP in a replica group (RULES.md D3000 to
//! D3006, D57). After one session of the owner's grants on the primary, a
//! holder of USER_ADMIN makes a monitoring user and a backup user, and a
//! holder of OPERATOR changes the storage limit and the client CA and moves
//! the primary, the owner never signing in again. A revoke reaches every
//! member and refuses the holder's next statement.

use turborel::db::Database;
use turborel::error::Code;
use turborel_server::settings::TLS_CLIENT_CA;
use turborel_test_support::database::rows;

use crate::common::Scratch;
use crate::replication::{Node, eventually, on_primary, ports, start};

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

/// Verifies: [EXTENSION] RULES.md D3000, D3001, D3002, D3003, D3006, D57.
/// On a group of three, MONITOR and BACKUP need no CREATE ROLE. After one
/// session of the owner's grants, ADM makes MON and BAK and grants them
/// MONITOR and BACKUP, and every member holds them. OPS, granted OPERATOR
/// and BACKUP and never the owner, sets the primary's storage limit and
/// the client CA, which reaches every member, and moves the primary to
/// another member, which then serves. The owner's revoke reaches every
/// member, and OPS's next SET DATABASE is refused (-104).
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
    for node in &nodes {
        assert!(eventually(|| node.db.setting(TLS_CLIENT_CA).is_ok_and(|v| v.to_string() == "clients.pem")), "{:?}", node.kept.all());
    }
    let to = me(first) % 3 + 1;
    handed_by_ops(&nodes, to);
    let member = nodes.iter().find(|n| me(n) == to).unwrap();
    assert!(eventually(|| member.serves()), "member {to} serves: {:?}", member.kept.all());
    on_primary(&nodes, |db| committed(db, "OWNER", &["REVOKE OPERATOR FROM ops CASCADE"]));
    let refused = |db: &Database| db.session("OPS").run("SET DATABASE STORAGE.MAX_BYTES = 0").err().map(|e| e.code);
    for node in &nodes {
        assert!(eventually(|| refused(&node.db) == Some(Code::Privilege)), "{:?}", node.kept.all());
    }
    for node in nodes {
        node.stop();
    }
}
