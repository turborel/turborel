//! An owner recovery staged on a stopped member of a replica group while
//! the others go on (RULES.md D2912, D3560). The member notes the owner's
//! verifier as it starts, before it catches up, so a password the group
//! set while it was stopped supersedes the staged one.

use std::sync::Arc;

use turborel::db::Database;
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel::value::{Decimal, Value};
use turborel_server::replication::staged;
use turborel_server::settings::TICK_MS;

use crate::common::Scratch;
use crate::replication::{Node, eventually, on_primary, ports, start, start_with_values};

/// The verifier `db` holds for the owner OWNER, if it has one.
fn owners(db: &Database) -> Option<Vec<u8>> {
    db.verifier("OWNER").ok().flatten()
}

/// Verifies: [DESIGN] RULES.md D2912, D2913, D3560. A backup of a group
/// of three is stopped and an owner recovery staged in its directory. The
/// primary then sets the owner another password, which both members
/// running hold. The member stopped is started again with ticks long
/// enough that it catches up before its first look at the request. It
/// tells `owner_recovery_superseded`, never `owner_recovered`, removes the
/// request, and every member keeps the password the group set. Regression
/// test (R-TEST-7): the member noted the owner's verifier at its first
/// look, a tick after it started, so having caught up it noted the
/// password set meanwhile, asked, and its staged one replaced that at
/// every member.
#[test]
fn a_password_set_while_a_member_was_stopped_supersedes_its_recovery() {
    let scratch = Scratch::new("owner-recovery-replicated");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let ports = ports(3);
    let mut nodes: Vec<Node> = (1..=3).map(|me| start(&scratch, (me, &ports), None, &runtime, true)).collect();
    on_primary(&nodes, |db| {
        if db.owner().map_err(|e| e.code)?.is_none() {
            db.create_user("OWNER", b"lost").map_err(|e| e.code)?;
            db.set_owner("OWNER").map_err(|e| e.code)?;
        }
        Ok(())
    });
    assert!(eventually(|| nodes.iter().all(|n| owners(&n.db).as_deref() == Some(b"lost".as_slice()))), "every member holds it");
    let backup = nodes.iter().position(|n| !n.serves()).unwrap();
    let stopped = nodes.remove(backup);
    let me = stopped.replica.transport().me().0;
    stopped.stop();
    let fs: Arc<dyn FileSystem> = Arc::new(OsFileSystem);
    let dir = scratch.path(&format!("node{me}"));
    staged::stage_owner_recovery(&fs, &dir, b"staged").unwrap();
    on_primary(&nodes, |db| db.set_verifier("OWNER", b"set").map_err(|e| e.code));
    assert!(eventually(|| nodes.iter().all(|n| owners(&n.db).as_deref() == Some(b"set".as_slice()))), "the others hold it");

    // Its first look waits a tick, so it catches up first.
    let slow = Value::Exact(Decimal::new(3000, 0));
    let again = start_with_values(&scratch, (me, &ports), (None, &runtime), (false, &[(TICK_MS, slow)]));
    let ended = |kind: &str| !again.kept.of(&format!("Replica {{ change: {kind} }}")).is_empty();
    assert!(eventually(|| ended("OwnerRecoverySuperseded") || ended("OwnerRecovered")), "{:?}", again.kept.all());
    assert!(ended("OwnerRecoverySuperseded") && !ended("OwnerRecovered"), "superseded: {:?}", again.kept.all());
    assert!(staged::staged_owner_recovery(&fs, &dir).unwrap().is_none(), "removed");
    nodes.push(again);
    assert!(eventually(|| nodes.iter().all(|n| owners(&n.db).as_deref() == Some(b"set".as_slice()))), "the password set stands");
    for node in nodes {
        node.stop();
    }
}
