//! \[EXTENSION\] Host plug-ins (RULES.md D229, D246 to D254), each served
//! by a real process of the example plug-in
//! (`plugin/examples/plugin_example`). Each is started before the database
//! opens, each object is registered as the host's own, and the node stops
//! when one fails. Pages and checksums are tested in
//! `host_plugins/pages.rs`. The log, catalog, spill and file system are
//! tested in `host_plugins/stores.rs`.

mod eviction;
mod pages;
mod stores;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use turborel::db::{Database, ServedConnections};
use turborel::plugin::bridge::hosted::trust::PluginServed;
use turborel::plugin::manifest::HostKind;
use turborel::value::Value;

use turborel::error::Code;

use crate::common::{Scratch, exec, rows};
use crate::plugins::fixture::{install, manifest};

/// The host objects a call or two serves, as a manifest declares them.
pub const SMALL: &str = "\
HOST ENCODING XOR (ID = 9001, OVERHEAD = 1);
HOST HASH FUNCTION XXH64 (ID = 9001, LENGTH = 8);
HOST CLOCK SYSTEM (EVERY = 5);
HOST KEYRING DERIVED;
HOST SERVED CONNECTIONS NOTED;
HOST BACKGROUND JOB TICK;
";

/// A scratch directory holding the host plug-in HOSTED of `objects`, its
/// directory, and the PLUGINS.HOST that names it.
pub fn hosted(test: &str, objects: &str) -> (Scratch, PathBuf, String) {
    let scratch = Scratch::new(test);
    let dir = install(&scratch.path("host"), ("HOSTED", "1.0.0"), &manifest("HOSTED", "1.0.0", "", objects));
    let spec = format!("HOSTED={}", dir.display());
    (scratch, dir, spec)
}

/// A database whose PLUGINS.HOST is `spec`, its host plug-ins started.
pub fn started(spec: &str) -> Database {
    let db = Database::new();
    db.set_setting("PLUGINS.HOST", &Value::Char(spec.into())).unwrap();
    db.start_host_plugins().unwrap();
    db
}

/// Makes the plug-in in `dir` die as it does `what`, or no longer.
pub fn crash(dir: &Path, what: &str, on: bool) {
    let file = dir.join(format!("crash.{what}"));
    if on {
        std::fs::write(file, "").unwrap();
    } else {
        drop(std::fs::remove_file(file));
    }
}

/// How long a test waits for what a plug-in's process is told or does
/// before it fails, as a hang and not as a slow runner.
pub const HANG: Duration = Duration::from_secs(120);

/// Waits for `done`, a state only a file the plug-in's process writes
/// shows, so it is looked at again until it holds or `HANG` has passed.
pub fn eventually(done: impl Fn() -> bool) -> bool {
    let until = Instant::now() + HANG;
    while Instant::now() < until {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    done()
}

/// Verifies: [EXTENSION] RULES.md D229, D246, D247, D252 to D254. The
/// host plug-in PLUGINS.HOST names starts before the database opens, and
/// each object it serves is registered as the host's own. Its encoding and
/// checksum are named by the settings, and its clock is read by
/// CURRENT_TIMESTAMP. Its keyring's keys are asked, its served connections
/// are asked, and its job runs. Each is shown in
/// INFORMATION_SCHEMA.HOST_PLUGINS to the database's owner.
#[test]
fn a_host_plugins_objects_are_the_hosts_own() {
    let (_scratch, dir, spec) = hosted("host_small", SMALL);
    let db = started(&spec);
    db.set_setting("STORAGE.ENCODINGS", &Value::Char("XOR".into())).unwrap();
    db.set_setting("STORAGE.CHECKSUM", &Value::Char("XXH64".into())).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION U").unwrap();
    let s = db.session("U");
    let year: i64 = rows(&s, "SELECT EXTRACT(YEAR FROM CURRENT_TIMESTAMP) FROM INFORMATION_SCHEMA.SCHEMATA FETCH FIRST 1 ROW ONLY")
        .unwrap()[0]
        .parse()
        .unwrap();
    assert!(year >= 2026, "the program's clock, pushed: {year}");
    let rings = db.host_keyrings().unwrap();
    assert_eq!(rings.len(), 1);
    assert_eq!(rings[0].key("k1").unwrap(), rings[0].key("k1").unwrap(), "a key asked twice is the same");
    assert_ne!(rings[0].key("k1").unwrap(), rings[0].key("k2").unwrap());
    let (declared, link) = db.host_objects(HostKind::ServedConnections).unwrap().remove(0);
    let served = PluginServed::new(&declared, link);
    assert!(!served.end(7) && !served.cancel(8), "NOTED ends and cancels none");
    assert_eq!(std::fs::read_to_string(dir.join("served.log")).unwrap(), "end 7\ncancel 8\n");
    assert!(eventually(|| std::fs::read_to_string(dir.join("tick.log")).is_ok_and(|t| t.lines().count() >= 2)), "the job ran, again after");
    assert!(db.jobs().iter().any(|j| j.label == "turborel-tick" && j.runs > 0), "shown among the database's jobs");
    assert!(db.jobs().iter().any(|j| j.label == "turborel-host-clock"), "the clock's ticking");
    assert_eq!(db.host_stopped().unwrap(), None);
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    let sql = "SELECT OBJECT_TYPE, OBJECT_NAME, IS_PINNED, COALESCE(LICENSE, '-'), STOPPED FROM INFORMATION_SCHEMA.HOST_PLUGINS ORDER BY OBJECT_TYPE";
    let shown = rows(&db.session("OWNER"), sql).unwrap();
    assert_eq!(shown.len(), 6, "{shown:?}");
    assert_eq!(shown[0], "BACKGROUND JOB,TICK,NO,-,NULL");
    assert_eq!(rows(&s, sql).unwrap(), Vec::<String>::new(), "the node's, shown to its owner alone");
}

/// Verifies: [EXTENSION] RULES.md D229. A manifest declares host objects
/// or extension objects, never both. An extension's manifest is no host
/// plug-in's. PLUGINS.HOST is the host's to set, never SQL's. A host
/// plug-in bringing package cryptography must have its program's digest
/// pinned.
#[test]
fn host_plugins_are_declared_by_the_host_alone() {
    let scratch = Scratch::new("host_declared");
    let mixed = install(
        &scratch.path("mixed"),
        ("MIXED", "1.0.0"),
        &manifest("MIXED", "1.0.0", "", "HOST CLOCK SYSTEM; FUNCTION PID() RETURNS BIGINT;"),
    );
    let db = Database::new();
    db.set_setting("PLUGINS.HOST", &Value::Char(format!("MIXED={}", mixed.display()).into())).unwrap();
    let refused = db.start_host_plugins().unwrap_err();
    assert!(refused.msg.contains("D229"), "{refused:?}");
    let extension = install(&scratch.path("ext"), ("EXT", "1.0.0"), &manifest("EXT", "1.0.0", "", "FUNCTION PID() RETURNS BIGINT;"));
    let db = Database::new();
    db.set_setting("PLUGINS.HOST", &Value::Char(format!("EXT={}", extension.display()).into())).unwrap();
    assert!(db.start_host_plugins().unwrap_err().msg.contains("CREATE EXTENSION"));
    let crypto = install(&scratch.path("crypto"), ("CRYPTO", "1.0.0"), &manifest("CRYPTO", "1.0.0", "", "HOST PACKAGE CRYPTO DIGESTS;"));
    let db = Database::new();
    db.set_setting("PLUGINS.HOST", &Value::Char(format!("CRYPTO={}", crypto.display()).into())).unwrap();
    assert!(db.start_host_plugins().unwrap_err().msg.contains("pin"));
    db.schema("CREATE SCHEMA AUTHORIZATION U").unwrap();
    let s = db.session("U");
    assert_eq!(exec(&s, "SET DATABASE PLUGINS.HOST = ''"), Err(Code::Privilege));
    assert_eq!(exec(&s, "SET PLUGINS.HOST = ''"), Err(Code::Privilege));
}

/// Verifies: [EXTENSION] RULES.md D229. A host plug-in's process dying
/// stops the node. Whoever asked is told why, once. Every statement after
/// is refused with SQLSTATE 38T11 until the database is opened again.
#[test]
fn a_host_plugins_failure_stops_the_node() {
    let (_scratch, dir, spec) = hosted("host_stops", SMALL);
    let db = started(&spec);
    let (telling, told) = std::sync::mpsc::channel();
    db.on_host_stop(Arc::new(move |why: &str| drop(telling.send(why.to_owned())))).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION U").unwrap();
    crash(&dir, "tick", true);
    // The stop is waited for as it is told, which comes after the node has
    // stopped. The bound only ends a run that would hang.
    let why = told.recv_timeout(HANG).expect("the job's process died, and the node was told");
    assert!(why.contains("HOSTED.TICK"), "{why}");
    assert_eq!(db.host_stopped().unwrap(), Some(why));
    assert_eq!(told.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty), "told once");
    let refused = db.session("U").run("VALUES 1").unwrap_err();
    assert_eq!(refused.sqlstate().as_str(), "38T11", "{refused:?}");
}
