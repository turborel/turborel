//! REPLICATION_ADMIN in a replica group (RULES.md D2950 to D2955, D57), on
//! nodes over TCP in the clear. A user the owner grants it adds, replaces
//! and removes members and moves the primary without the owner's password,
//! each change told with its name. A user without it is refused, and a
//! revoke reaches every member and refuses the holder's next statement.

use turborel::db::Database;
use turborel::error::Code;
use turborel_server::settings::MEMBERS;
use turborel_test_support::database::rows;

use crate::common::Scratch;
use crate::replication::{Node, at_one_epoch, eventually, on_primary, ports, start, start_with};

/// What REPLICAS shows of the members and their epoch.
const SHOWN: &str = "SELECT MEMBER, EPOCH FROM INFORMATION_SCHEMA.REPLICAS ORDER BY MEMBER";

/// A members list malformed, refused for its form (SQLCODE -103) once its
/// user is let run it.
const MALFORMED: &str = "ALTER DATABASE REPLICATION MEMBERS '1=localhost'";

/// Owner OWNER, OPS granted REPLICATION_ADMIN, and CAROL, granted nothing,
/// made on the primary `db` where each is not yet.
fn administered(db: &Database) -> Result<(), Code> {
    if db.owner().map_err(|e| e.code)?.is_none() {
        db.create_user("OWNER", b"x").map_err(|e| e.code)?;
        db.set_owner("OWNER").map_err(|e| e.code)?;
    }
    for user in ["OPS", "CAROL"] {
        if !db.is_user(user).map_err(|e| e.code)? {
            db.create_user(user, b"x").map_err(|e| e.code)?;
        }
    }
    if !db.holds_replication_admin("OPS").map_err(|e| e.code)? {
        let s = db.session("OWNER");
        s.run("GRANT REPLICATION_ADMIN TO ops").map_err(|e| e.code)?;
        s.commit().map_err(|e| e.code)?;
    }
    Ok(())
}

/// Node `node`'s member number.
fn me(node: &Node) -> u32 {
    node.replica.transport().me().0
}

/// The members `members` as ALTER DATABASE REPLICATION MEMBERS names them,
/// member `m` at `ports[m - 1]`.
fn list(ports: &[u16], members: &[u32]) -> String {
    let at = |m: u32| ports[usize::try_from(m).unwrap() - 1];
    members.iter().map(|&m| format!("{m}=localhost:{}", at(m))).collect::<Vec<_>>().join(",")
}

/// Waits until `node` shows OPS, which sees REPLICAS as the owner does, the
/// members `members` alone at one epoch of `least` or more.
fn shows(node: &Node, members: &[u32], least: u64) {
    let named: Vec<String> = members.iter().map(u32::to_string).collect();
    let named: Vec<&str> = named.iter().map(String::as_str).collect();
    let seen = || rows(&node.db.session("OPS"), SHOWN);
    assert!(eventually(|| seen().is_ok_and(|r| at_one_epoch(&r, &named, least))), "{:?} {:?}", seen(), node.kept.all());
}

/// Changes the members to `members` as OPS, on whichever node of `nodes`
/// serves, and waits until each node of `nodes` among them shows them at
/// one epoch of `least` or more. The node the change was made on told it
/// `reconfigured` by OPS.
fn changed(nodes: &[Node], ports: &[u16], members: &[u32], least: u64) {
    let sql = format!("ALTER DATABASE REPLICATION MEMBERS '{}'", list(ports, members));
    let on = on_primary(nodes, |db| db.session("OPS").run(&sql).map(drop).map_err(|e| e.code));
    assert!(told_by_ops(on, "Reconfigured"), "{:?}", on.kept.all());
    for node in nodes.iter().filter(|n| members.contains(&me(n))) {
        shows(node, members, least);
    }
}

/// Whether the node `on` told a change of `kind` asked by OPS.
fn told_by_ops(on: &Node, kind: &str) -> bool {
    on.kept.of(kind).iter().any(|e| e.contains("by: Some(\"OPS\")"))
}

/// The owner's revoke of REPLICATION_ADMIN from OPS, made on the primary
/// `db` unless it is made already.
fn revoked(db: &Database) -> Result<(), Code> {
    if db.holds_replication_admin("OPS").map_err(|e| e.code)? {
        let s = db.session("OWNER");
        s.run("REVOKE REPLICATION_ADMIN FROM ops CASCADE").map_err(|e| e.code)?;
        s.commit().map_err(|e| e.code)?;
    }
    Ok(())
}

/// Verifies: [EXTENSION] RULES.md D2950, D2952, D2954, D2955, D57. On a
/// group of three nodes the owner grants OPS REPLICATION_ADMIN, and CAROL,
/// granted nothing, is refused a change of the members (-104). OPS adds a
/// fourth node, replaces a backup stopped as failed by a fifth node, by
/// removing it and adding the fifth, and removes the fourth, which is told
/// `removed`. Each change reaches every member, as REPLICAS shows OPS, and
/// is told `reconfigured` by OPS. OPS hands the primacy to a backup, told
/// `handed_over` by OPS. The owner's revoke reaches a backup, where OPS's
/// next statement is refused (-104) in the session whose statement before
/// passed the check.
#[test]
fn a_holder_adds_replaces_and_removes_members() {
    let scratch = Scratch::new("replication-admin");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let ports = ports(5);
    let mut nodes: Vec<Node> = (1..=3).map(|m| start(&scratch, (m, &ports[..3]), None, &runtime, true)).collect();
    on_primary(&nodes, administered);
    assert!(eventually(|| nodes.iter().all(|n| n.db.holds_replication_admin("OPS").unwrap_or(false))));
    let grow = format!("ALTER DATABASE REPLICATION MEMBERS '{}'", list(&ports, &[1, 2, 3, 4]));
    for node in &nodes {
        assert_eq!(node.db.session("CAROL").run(&grow).err().map(|e| e.code), Some(Code::Privilege), "member {}", me(node));
    }

    changed(&nodes, &ports, &[1, 2, 3, 4], 1);
    nodes.push(start(&scratch, (4, &ports[..4]), None, &runtime, false));
    shows(&nodes[3], &[1, 2, 3, 4], 1);

    let failed = nodes.iter().position(|n| !n.serves() && [2, 3].contains(&me(n))).unwrap();
    let gone = me(&nodes[failed]);
    nodes.remove(failed).stop();
    let kept: Vec<u32> = [1, 2, 3, 4].into_iter().filter(|&m| m != gone).collect();
    changed(&nodes, &ports, &kept, 2);
    let with_fifth = [kept.as_slice(), &[5]].concat();
    let fifth = list(&ports, &with_fifth);
    nodes.push(start_with(&scratch, (5, &ports), (None, &runtime), (false, &[(MEMBERS, fifth.as_str())])));
    changed(&nodes, &ports, &with_fifth, 3);

    let left: Vec<u32> = with_fifth.iter().copied().filter(|&m| m != 4).collect();
    changed(&nodes, &ports, &left, 4);
    let fourth = nodes.iter().find(|n| me(n) == 4).unwrap();
    assert!(eventually(|| fourth.kept.all().iter().any(|e| e.contains("Removed"))), "{:?}", fourth.kept.all());

    let staying: Vec<&Node> = nodes.iter().filter(|n| me(n) != 4).collect();
    let (handed, to) = hand_over_as_ops(&staying);
    assert!(told_by_ops(handed, "HandedOver"), "{:?}", handed.kept.all());

    let member = staying.iter().find(|n| me(n) == to).unwrap();
    assert!(eventually(|| member.serves()), "member {to} serves: {:?}", member.kept.all());

    // A session of a backup apart from the hand-over, opened again until
    // one has its statement pass the check, as the view change settles.
    let backup = staying.iter().find(|n| ![me(handed), to].contains(&me(n))).unwrap();
    let mut found = None;
    assert!(eventually(|| {
        let s = backup.db.session("OPS");
        let passed = s.run(MALFORMED).err().map(|e| e.code) == Some(Code::SyntaxRule);
        found = passed.then_some(s);
        passed
    }));
    let ops = found.unwrap();
    on_primary(&nodes, revoked);
    assert!(eventually(|| backup.db.holds_replication_admin("OPS").is_ok_and(|held| !held)), "{:?}", backup.kept.all());
    assert_eq!(ops.run(MALFORMED).err().map(|e| e.code), Some(Code::Privilege), "its next statement");
    drop(ops);
    for node in nodes {
        node.stop();
    }
}

/// Hands the primacy, as OPS, from whichever node of `nodes` serves to
/// another member, again while under load a hand-over is refused or its
/// node is deposed first. It returns the node that began it and the
/// member it handed to.
fn hand_over_as_ops<'a>(nodes: &[&'a Node]) -> (&'a Node, u32) {
    let mut began = None;
    assert!(
        eventually(|| {
            let Some(node) = nodes.iter().find(|n| n.serves()) else { return false };
            let Some(to) = nodes.iter().map(|n| me(n)).find(|&m| m != me(node)) else { return false };
            let ran = node.db.session("OPS").run(&format!("ALTER DATABASE REPLICATION PRIMARY TO {to}"));
            began = ran.is_ok().then_some((*node, to));
            began.is_some()
        }),
        "the primacy was not handed over: {:?}",
        nodes.iter().map(|n| n.kept.all()).collect::<Vec<_>>()
    );
    began.unwrap()
}
