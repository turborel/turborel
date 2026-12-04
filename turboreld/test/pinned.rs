//! The users the node pins, USERS.PINNED, given by the program's
//! configuration file and taken again from it on SIGHUP (RULES.md D3381,
//! D3382).

use turborel_client::connection::{self, Trust};
use turborel_test_support::Scratch;
use turborel_test_support::client::state;

use crate::held::{address, done_at, eventually, stopped, words};
use crate::program::{Running, config, running};

/// The SQLSTATE `sql` is refused with at `node`, as the owner, none if it
/// is done.
fn refused_at(node: &Running, sql: &str) -> Option<String> {
    let mut c = connection::connect(address(node), "OWNER", &mut Trust).unwrap();
    let failure = c.query(sql).err().map(|e| state(&e).0.to_owned());
    drop(c.query("ROLLBACK"));
    drop(c.terminate());
    failure
}

/// Verifies: [EXTENSION] RULES.md D3381, D3382, D3384. A configuration
/// file that pins SVC, a user not yet made, pins it once the owner makes
/// it, so the owner's ALTER USER of its password is refused with SQLSTATE
/// 42T03 and its DROP USER with 42T05. A real SIGHUP to the running
/// program, the file now pinning no one, takes the setting again with no
/// restart, and the owner drops SVC.
#[test]
fn sighup_takes_the_pinned_users_again_from_the_file() {
    let scratch = Scratch::new("turboreld-pinned-sighup");
    let file = scratch.path("pinned.toml");
    std::fs::write(&file, "[USERS]\nPINNED = 'svc'\n").unwrap();
    let (dir, at) = (scratch.path("db").display().to_string(), file.display().to_string());
    let mut node = config(&words(&["--dir", &dir, "--set", "SERVER.PORT=0", "--set", "SERVER.TRUST_LOCAL=ON", "--config", &at]));
    node.owner = Some(turboreld::Owner { name: "OWNER".into(), password: Some("secret".into()) });
    let node = running(node);
    assert!(done_at(&node, "OWNER", "CREATE USER svc CERTIFICATE"), "made after the start");
    assert_eq!(refused_at(&node, "ALTER USER svc PASSWORD 'p'").as_deref(), Some("42T03"), "its password");
    assert_eq!(refused_at(&node, "DROP USER svc").as_deref(), Some("42T05"), "dropped");
    std::fs::write(&file, "").unwrap();
    assert!(std::process::Command::new("kill").args(["-HUP", &std::process::id().to_string()]).status().unwrap().success());
    assert!(eventually(|| done_at(&node, "OWNER", "DROP USER svc")), "pinned no more after SIGHUP");
    stopped(node);
}
