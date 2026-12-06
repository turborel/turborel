//! `turborel extension`, `turborel admin` and `turborel range`, run as
//! processes, and the calls `turborel range` makes.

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

/// Verifies: [EXTENSION] RULES.md D3610, D3618. `turborel range` alone
/// prints its usage and succeeds. A command written wrong, TLS that
/// verifies with no authority trusted, and a server of no cluster, which
/// refuses a connection naming a range with SQLSTATE 08004, each fail
/// with status 1, saying why after the program's command. `--batch-bytes`
/// of 0, of one past its most, or of no number is written wrong (RULES.md
/// D3925), and the usage tells its default and most.
#[test]
fn range_commands_run_as_a_process() {
    let usage = program(&["range"]);
    assert!(usage.status.success());
    assert!(said(&usage).0.starts_with("usage: turborel range"), "{:?}", said(&usage));
    let (default, most) = (turborel_client::ranges::DEFAULT_BATCH_BYTES, turborel_client::ranges::MOST_BATCH_BYTES);
    assert!(said(&usage).0.contains(&format!("batches of N bytes, {default} unless --batch-bytes names from 1 to\n{most}")));
    let db = Database::new();
    db.create_user("X", b"x").unwrap();
    db.set_owner("X").unwrap();
    let server = start(&db, &[]);
    let port = server.address.port().to_string();
    let clear = ["range", "-p", &port, "-U", "X", "--tls-mode", "disable"];
    let words = |more: &[&'static str]| [&clear[..], more].concat();
    // Written wrong, refused as the command line is read.
    for (wrong, why) in [
        (words(&["bounds", "0"]), "0 is no range"),
        (words(&["split", "1", "m"]), "a range's number is needed"),
        (words(&["merge", "1", "2", "3"]), "merge takes 2 words"),
        (words(&["move", "1"]), "move is no command"),
        (words(&["--batch-bytes", "0", "bounds", "1"]), "--batch-bytes takes a whole number from 1 to 4194304, not 0"),
        (words(&["--batch-bytes", "4194305", "bounds", "1"]), "not 4194305"),
        (words(&["--batch-bytes", "many", "bounds", "1"]), "not many"),
        (words(&["bounds", "1", "--batch-bytes"]), "--batch-bytes needs a value"),
    ] {
        let ran = program(&wrong);
        assert_eq!(ran.status.code(), Some(1), "{wrong:?}: {:?}", said(&ran));
        let (_, err) = said(&ran);
        assert!(err.starts_with("turborel: ") && err.contains(why), "{wrong:?}: {err}");
    }
    // Refused as the command runs.
    for (wrong, why) in [
        (vec!["range", "-p", &port, "-U", "X", "bounds", "1"], "no certificate authority is trusted"),
        (words(&["--schema", "S", "bounds", "1"]), "08004"),
    ] {
        let ran = program(&wrong);
        assert_eq!(ran.status.code(), Some(1), "{wrong:?}: {:?}", said(&ran));
        let (_, err) = said(&ran);
        assert!(err.starts_with("turborel range: ") && err.contains(why), "{wrong:?}: {err}");
    }
}

/// Verifies: [EXTENSION] RULES.md D3612, D3614, D3615, D3618. The calls
/// `turborel range` makes, over two servers as ranges 1 and 2, write the
/// bounds of the ranges each names, as the Operator's Guide prints them:
/// range 1 bounded, split at m into range 2, which takes its keys from m
/// up, and range 2 merged back, forwarded to range 1, which holds every
/// key again. A move that makes no sense fails, saying why. The moves
/// copy in batches of one byte, so each row is its own statement, and
/// move the same keys (RULES.md D3925). A batch of 0 bytes is refused.
#[test]
fn range_commands_move_keys_and_tell_bounds() {
    use std::sync::Arc;
    use std::time::Duration;
    use turborel_cli::range::{Move, client, run};
    use turborel_client::connection::Trust;
    use turborel_client::ranges::{Connect, SCHEMA_DEFAULT};
    use turborel_client::target::{Target, connect_to};
    let servers: Vec<_> = (0..2).map(|_| start(&Database::new(), &[])).collect();
    let addresses: Vec<_> = servers.iter().map(|s| s.address).collect();
    let connect: Connect = Arc::new(move |range| {
        let mut connection = connect_to(&Target::Tcp(addresses[usize::try_from(range - 1).unwrap()]), "X", &mut Trust)?;
        connection.set_read_timeout(Some(Duration::from_secs(20)))?;
        Ok(connection)
    });
    assert!(client(Arc::clone(&connect), SCHEMA_DEFAULT, (Duration::from_secs(30), 0)).is_err(), "a batch of no bytes");
    let ranges = Arc::new(client(connect, SCHEMA_DEFAULT, (Duration::from_secs(30), 1)).unwrap());
    let shown = |command: Move| {
        let mut out = Vec::new();
        run(&ranges, &command, &mut out).map(|()| String::from_utf8(out).unwrap())
    };
    assert_eq!(shown(Move::Bound(1)).unwrap(), "range 1 serving low \"\" high none below 0 above 0 peer 0\n");
    let mut txn = ranges.begin();
    for key in ["a", "b", "x", "y"] {
        txn.put(key, "1");
    }
    txn.commit().unwrap();
    assert!(shown(Move::Merge(1, 2)).is_err(), "range 2 keeps no bounds");
    let split = shown(Move::Split(1, "m".to_owned(), 2)).unwrap();
    assert_eq!(
        split,
        "range 1 serving low \"\" high \"m\" below 0 above 2 peer 0\nrange 2 serving low \"m\" high none below 1 above 0 peer 1\n"
    );
    let merged = shown(Move::Merge(1, 2)).unwrap();
    assert_eq!(
        merged,
        "range 1 serving low \"\" high none below 0 above 0 peer 0\nrange 2 forwarded low \"m\" high none below 1 above 0 peer 1\n"
    );
    let mut read = ranges.begin();
    assert_eq!(read.get("y").unwrap().as_deref(), Some("1"), "range 1 holds every key again");
}
