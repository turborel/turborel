//! The node's bound on where backups go, BACKUP.TARGETS, given by the
//! program's configuration file, taken again from it on SIGHUP, and shown
//! in INFORMATION_SCHEMA.SERVER as it holds (RULES.md D3050, D3054, D3055).

use std::path::Path;

use turborel_client::connection::{self, Trust};
use turborel_test_support::Scratch;
use turborel_test_support::client::state;

use crate::held::{address, done_at, eventually, rows_at, stopped, words};
use crate::program::{Running, config, running};

/// What SERVER shows of the targets.
const SHOWN: &str = "SELECT BACKUP_TARGETS FROM INFORMATION_SCHEMA.SERVER";

/// The SQLSTATE `sql` is refused with at `node`, as `user`.
fn refused_at(node: &Running, user: &str, sql: &str) -> String {
    let mut c = connection::connect(address(node), user, &mut Trust).unwrap();
    let failure = c.query(sql).unwrap_err();
    drop(c.terminate());
    state(&failure).0.to_owned()
}

/// A configuration file's text, listing `path` alone in BACKUP.TARGETS.
fn listing(path: &Path) -> String {
    format!("[BACKUP]\nTARGETS = '{}'\n", path.display())
}

/// Verifies: [EXTENSION] RULES.md D3050, D3054, D3055. A configuration
/// file that lists a directory in BACKUP.TARGETS holds the owner to it
/// from the start, a backup there done and one to another directory
/// refused with SQLSTATE 42T02 and the directory not made. SERVER shows
/// the list. A real SIGHUP to the running program, the file now listing
/// the other, takes it again with no restart, so the other is allowed and
/// the first refused.
#[test]
fn sighup_takes_the_targets_of_backups_again_from_the_file() {
    let scratch = Scratch::new("turboreld-targets-sighup");
    let (file, kept, other) = (scratch.path("targets.toml"), scratch.path("kept"), scratch.path("other"));
    std::fs::write(&file, listing(&kept)).unwrap();
    let (dir, at) = (scratch.path("db").display().to_string(), file.display().to_string());
    let mut node = config(&words(&["--dir", &dir, "--set", "SERVER.PORT=0", "--set", "SERVER.TRUST_LOCAL=ON", "--config", &at]));
    node.owner = Some(turboreld::Owner { name: "OWNER".into(), password: Some("secret".into()) });
    let node = running(node);
    let backup = |path: &Path| format!("BACKUP DATABASE TO '{}'", path.display());
    assert!(done_at(&node, "OWNER", &backup(&kept)), "a listed directory");
    assert_eq!(refused_at(&node, "OWNER", &backup(&other)), "42T02", "another");
    assert!(!other.exists(), "not made");
    assert_eq!(rows_at(&node, "OWNER", SHOWN), [kept.display().to_string()], "shown");
    std::fs::write(&file, listing(&other)).unwrap();
    assert!(std::process::Command::new("kill").args(["-HUP", &std::process::id().to_string()]).status().unwrap().success());
    assert!(eventually(|| rows_at(&node, "OWNER", SHOWN) == [other.display().to_string()]), "taken again on SIGHUP");
    assert!(done_at(&node, "OWNER", &backup(&other)), "the other now listed");
    assert_eq!(refused_at(&node, "OWNER", &backup(&kept)), "42T02", "the first no longer");
    stopped(node);
}
