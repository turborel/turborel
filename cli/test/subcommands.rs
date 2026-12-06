//! `turborel extension`, `turborel admin` and `turborel range`, run as
//! processes, and the hand-offs `turborel range` runs.

use std::process::{Command, Output};

use turborel::db::Database;

use crate::common::{Scratch, start};

/// `turborel` run with `args`.
fn program(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_turborel")).args(args).env_remove(turborel_cli::PASSWORD_VARIABLE).output().unwrap()
}

/// What `run` wrote to standard output and standard error.
fn said(run: &Output) -> (String, String) {
    (String::from_utf8(run.stdout.clone()).unwrap(), String::from_utf8(run.stderr.clone()).unwrap())
}

/// Verifies: [DESIGN] RULES.md D46, D215. `turborel extension` alone
/// prints its usage and succeeds. A command of it runs, its output
/// written, and one that fails says why, prefixed by the program's
/// command, and fails.
#[test]
fn extension_commands_run_as_a_process() {
    let usage = program(&["extension"]);
    assert!(usage.status.success());
    assert!(said(&usage).0.starts_with("usage: turborel extension COMMAND"), "{:?}", said(&usage));
    let scratch = Scratch::new("cli-extension-process");
    let set = format!("PLUGINS.DIRECTORIES={}", scratch.path("plugins").display());
    let listed = program(&["extension", "list", "--set", &set]);
    assert!(listed.status.success(), "{:?}", said(&listed));
    let unknown = program(&["extension", "info", "NO_SUCH_PACKAGE", "--set", &set]);
    assert!(!unknown.status.success());
    assert!(said(&unknown).1.starts_with("turborel extension: "), "{:?}", said(&unknown));
}

/// Verifies: [DESIGN] RULES.md D215, D218. `turborel admin` alone prints
/// its usage and succeeds. A command answered succeeds, its output
/// written. One refused fails with status 1, saying why. A server not
/// reached fails, saying why.
#[test]
fn admin_commands_run_as_a_process() {
    let usage = program(&["admin"]);
    assert!(usage.status.success());
    assert!(said(&usage).0.starts_with("usage: turborel admin"), "{:?}", said(&usage));
    let db = Database::new();
    db.create_user("X", b"x").unwrap();
    db.set_owner("X").unwrap();
    let server = start(&db, &[]);
    let port = server.address.port().to_string();
    let ping = program(&["admin", "-p", &port, "-U", "X", "--tls-mode", "disable", "ping"]);
    assert!(ping.status.success(), "{:?}", said(&ping));
    assert!(said(&ping).0.contains(" answers, in "), "{:?}", said(&ping));
    let refused = program(&["admin", "-p", &port, "-U", "X", "--tls-mode", "disable", "kill", "999999"]);
    assert_eq!(refused.status.code(), Some(1), "{:?}", said(&refused));
    assert!(said(&refused).1.starts_with("turborel admin: "), "{:?}", said(&refused));
    let unreached = program(&["admin", "-p", "1", "-U", "X", "--tls-mode", "disable", "ping"]);
    assert!(!unreached.status.success());
    assert!(said(&unreached).1.starts_with("turborel admin: "), "{:?}", said(&unreached));
}

/// Verifies: [EXTENSION] RULES.md D3618, D3793. `turborel range` alone
/// prints its usage and succeeds. A command written wrong, TLS that
/// verifies with no authority trusted, and a database that spans no
/// ranges, which refuses ALTER RANGE with SQLCODE -900, each fail with
/// status 1, saying why after the program's command.
#[test]
fn range_commands_run_as_a_process() {
    let usage = program(&["range"]);
    assert!(usage.status.success());
    assert!(said(&usage).0.starts_with("usage: turborel range"), "{:?}", said(&usage));
    assert!(said(&usage).0.contains("split RANGE TARGET TABLE VALUE..."), "{:?}", said(&usage));
    let db = Database::new();
    db.create_user("X", b"x").unwrap();
    db.set_owner("X").unwrap();
    let server = start(&db, &[]);
    let port = server.address.port().to_string();
    let clear = ["range", "-p", &port, "-U", "X", "--tls-mode", "disable"];
    let words = |more: &[&'static str]| [&clear[..], more].concat();
    // Written wrong, refused as the command line is read.
    for (wrong, why) in [
        (words(&["bound", "0"]), "0 is no range"),
        (words(&["bound", "1", "2"]), "bound takes 1 words"),
        (words(&["split", "1", "2", "APP.T"]), "split needs a value of APP.T's primary key"),
        (words(&["merge", "1", "2", "3"]), "merge takes 2 words"),
        (words(&["move", "1"]), "move needs a table"),
        (words(&["bounds", "1"]), "bounds is no command"),
    ] {
        let ran = program(&wrong);
        assert_eq!(ran.status.code(), Some(1), "{wrong:?}: {:?}", said(&ran));
        let (_, err) = said(&ran);
        assert!(err.starts_with("turborel: ") && err.contains(why), "{wrong:?}: {err}");
    }
    // Refused as the command runs.
    for (wrong, why) in [
        (vec!["range", "-p", &port, "-U", "X", "bound", "1"], "no certificate authority is trusted"),
        (words(&["bound", "1"]), "spans no ranges"),
    ] {
        let ran = program(&wrong);
        assert_eq!(ran.status.code(), Some(1), "{wrong:?}: {:?}", said(&ran));
        let (_, err) = said(&ran);
        assert!(err.starts_with("turborel range: ") && err.contains(why), "{wrong:?}: {err}");
    }
}

/// Verifies: [EXTENSION] RULES.md D3614, D3615, D3618, D3793. `turborel
/// range` run as a process at range 1's server, of a database of two
/// ranges of this process, each reaching the other: range 1 bounded,
/// split at key 100 into range 2, its boundary moved down to 50, and
/// range 2 merged back, each command saying what it did, and the rows
/// each range holds moving with the keys.
#[test]
fn range_commands_hand_keys_off() {
    use std::sync::Arc;
    use turborel::log::MemoryLog;
    use turborel::span::Ranger;
    use turborel_test_support::spans::LocalRanges;
    let dbs: Vec<Database> = (0..2)
        .map(|_| {
            let db = Database::new();
            db.set_log(Arc::new(MemoryLog::new())).unwrap();
            db
        })
        .collect();
    let views = [LocalRanges::new(1), LocalRanges::new(2)];
    views[0].hold(2, &dbs[1]);
    views[1].hold(1, &dbs[0]);
    for (db, view) in dbs.iter().zip(&views) {
        let given: Arc<dyn Ranger> = Arc::<LocalRanges>::clone(view);
        db.set_ranger(Some(given)).unwrap();
    }
    dbs[0].create_user("X", b"x").unwrap();
    dbs[0].set_owner("X").unwrap();
    dbs[0].schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY)").unwrap();
    let s = dbs[0].session("APP");
    let values: Vec<String> = (0..200).map(|k| format!("({k})")).collect();
    s.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    s.commit().unwrap();
    let server = start(&dbs[0], &[]);
    let port = server.address.port().to_string();
    let range = |more: &[&str]| {
        let ran = program(&[&["range", "-p", &port, "-U", "X", "--tls-mode", "disable"][..], more].concat());
        assert!(ran.status.success(), "{more:?}: {:?}", said(&ran));
        said(&ran).0
    };
    let count = |db: &Database| {
        let ranger = db.ranger();
        db.set_ranger(None).unwrap();
        let read = turborel_test_support::database::rows(&db.session("APP"), "SELECT COUNT(*) FROM T").unwrap();
        db.set_ranger(ranger).unwrap();
        read.concat()
    };
    assert_eq!(range(&["bound", "1"]), "Range 1 holds every key.\n");
    assert_eq!(range(&["split", "1", "2", "APP.T", "100"]), "Range 1 gave its keys from APP.T (100) to range 2.\n");
    assert_eq!(count(&dbs[1]), "100", "range 2 holds the rows from 100");
    assert_eq!(range(&["move", "1", "APP.T", "50"]), "The boundary of range 1 is at APP.T (50).\n");
    assert_eq!(count(&dbs[1]), "150", "range 2 holds the rows from 50");
    assert_eq!(range(&["merge", "2", "1"]), "Range 2 gave every key to range 1.\n");
    assert_eq!((count(&dbs[0]), count(&dbs[1])), ("200".to_owned(), "0".to_owned()), "range 1 holds every row again");
}
