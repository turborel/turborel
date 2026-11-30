//! The examples of the Operator's Guide's chapter of diagnostics and of
//! the Client Reference's chapter of host plug-ins, run as printed, by
//! the database's owner, ANN.

use std::time::{Duration, Instant};

use turborel::db::Database;
use turborel::value::Value;

use super::Client;
use crate::common::{Scratch, plugin_example};

/// A database ANN owns, of ANN's schema.
fn owned() -> Database {
    let db = Database::new();
    db.create_user("ANN", b"x").unwrap();
    db.set_owner("ANN").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION ANN").unwrap();
    db
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8. The examples of the chapter of
/// diagnostics run as printed.
#[test]
fn the_diagnostics_examples_run_as_printed() {
    let db = owned();
    assert!(Client::of(&db, "ANN").page("operator/08-diagnostics.md") > 0, "it shows its examples' output");
}

/// The host objects of the plug-in VAULT the chapter runs.
const VAULT: &str = "HOST ENCODING XOR (ID = 9001, OVERHEAD = 1); HOST BACKGROUND JOB TICK;";

/// A database ANN owns, its host plug-in VAULT, the example plug-in's
/// program, installed under `scratch` and started. It returns the
/// plug-in's directory too.
fn vaulted(scratch: &Scratch) -> (Database, std::path::PathBuf) {
    let dir = scratch.path("vault");
    std::fs::create_dir_all(&dir).unwrap();
    let exe = format!("plugin_example{}", std::env::consts::EXE_SUFFIX);
    let manifest = format!("NAME VAULT; VERSION '1.0.0'; PROTOCOL 1; EXECUTABLE '{exe}';\n{VAULT}\n");
    std::fs::write(dir.join("turborel-plugin.manifest"), manifest).unwrap();
    if std::fs::hard_link(plugin_example(), dir.join(&exe)).is_err() {
        std::fs::copy(plugin_example(), dir.join(&exe)).unwrap();
    }
    let db = owned();
    db.set_setting("PLUGINS.HOST", &Value::Char(format!("VAULT={}", dir.display()).into())).unwrap();
    db.start_host_plugins().unwrap();
    (db, dir)
}

/// Waits up to ten seconds for `done`.
fn eventually(done: impl Fn() -> bool) -> bool {
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until && !done() {
        std::thread::sleep(Duration::from_millis(20));
    }
    done()
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D229, D246. The examples of
/// host plug-ins run as printed, of the plug-in VAULT, its encoding XOR
/// and its job TICK, once the job has run. Those of a host plug-in that
/// failed run in a database of their own, of a table T, once VAULT's
/// process has died in its job.
#[test]
fn the_host_plugin_examples_run_as_printed() {
    let page = "client/12-plugins-host.md";
    let scratch = Scratch::new("manual-host");
    let (db, _dir) = vaulted(&scratch);
    assert!(eventually(|| db.jobs().iter().any(|j| j.label == "turborel-tick" && j.runs > 0)), "the job ran");
    let mut ann = Client::of(&db, "ANN");
    for heading in ["## Encodings and checksums", "## Jobs"] {
        assert!(ann.section(page, heading, &scratch) > 0, "{heading} shows its examples");
    }
    let scratch = Scratch::new("manual-host-failed");
    let (db, dir) = vaulted(&scratch);
    let mut ann = Client::of(&db, "ANN");
    ann.set_up("CREATE TABLE T (K INTEGER); COMMIT");
    std::fs::write(dir.join("crash.tick"), "").unwrap();
    assert!(eventually(|| db.host_stopped().unwrap().is_some()), "the job's process died");
    assert!(ann.section(page, "## When a host plug-in fails", &scratch) > 0, "it shows its example");
}
