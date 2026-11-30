//! The examples of the chapter on host plug-ins, run as printed. The host
//! plug-in VAULT is the example plug-in, `plugin/examples/plugin_example`,
//! built with the tests, serving the encoding XOR, a clock and the job
//! TICK. Its encoding is set first, then its job is seen to have run, and
//! then its process dies as the job runs, so the node stops, as the page's
//! example of a failure shows. The listing of `turborel admin
//! host-plugins` counts calls, which depend on the time, so it is not run.

use std::path::Path;
use std::time::{Duration, Instant};

use turborel::db::Database;
use turborel::value::Value;

use super::{Client, Example, examples};
use crate::common::{Scratch, plugin_example};

/// The page.
const PAGE: &str = "client/12-plugins-host.md";
/// The objects VAULT serves.
const OBJECTS: &str = "\
HOST ENCODING XOR (ID = 9001, OVERHEAD = 1);
HOST CLOCK SYSTEM (EVERY = 10);
HOST BACKGROUND JOB TICK;
";

/// Installs VAULT under `root`, and gives its directory.
fn install(root: &Path) -> std::path::PathBuf {
    let dir = root.join("VAULT").join("1.0.0");
    std::fs::create_dir_all(&dir).unwrap();
    let exe = format!("plugin_example{}", std::env::consts::EXE_SUFFIX);
    let manifest = format!("NAME VAULT; VERSION '1.0.0'; PROTOCOL 1; EXECUTABLE '{exe}';\n{OBJECTS}");
    std::fs::write(dir.join("turborel-plugin.manifest"), manifest).unwrap();
    if std::fs::hard_link(plugin_example(), dir.join(&exe)).is_err() {
        std::fs::copy(plugin_example(), dir.join(&exe)).unwrap();
    }
    dir
}

/// Whether `done` comes true within ten seconds.
fn eventually(mut done: impl FnMut() -> bool) -> bool {
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(10) {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    done()
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D229, D246. The examples of
/// host plug-ins run as printed, by ANN, the database's owner: VAULT's
/// encoding set, its job run, and the node stopped once its process died.
#[test]
fn the_host_plugin_examples_run_as_printed() {
    let scratch = Scratch::new("manual-hosted");
    let dir = install(&scratch.path("host"));
    let db = Database::new();
    db.set_setting("PLUGINS.HOST", &Value::Char(format!("VAULT={}", dir.display()).into())).unwrap();
    db.start_host_plugins().unwrap();
    db.create_user("ANN", b"x").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION ANN CREATE TABLE T (K INTEGER)").unwrap();
    let mut ann = Client::of(&db, "ANN");
    let sql: Vec<(String, String)> = examples(PAGE)
        .into_iter()
        .filter_map(|e| match e {
            Example::Sql { sql, shown } => Some((sql.clone(), shown.unwrap_or_else(|| panic!("{PAGE} shows no output of:\n{sql}")))),
            Example::Shell(_) => None,
        })
        .collect();
    let [(failed, after_failing), (encoded, after_encoding), (ticked, after_ticking)] = &sql[..] else {
        panic!("{PAGE} shows three examples of SQL, not {}", sql.len())
    };
    assert_eq!(&ann.shown(encoded), after_encoding, "{PAGE}:\n{encoded}");
    assert!(eventually(|| ann.shown(ticked) == *after_ticking), "{PAGE}, the job runs:\n{ticked}\n{}", ann.shown(ticked));
    std::fs::write(dir.join("crash.tick"), "").unwrap();
    assert!(eventually(|| db.host_stopped().unwrap().is_some()), "the job's process died");
    assert_eq!(&ann.shown(failed), after_failing, "{PAGE}:\n{failed}");
}
