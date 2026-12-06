//! `turboreld`'s commands on a database no server holds, run as a
//! process. They are its release, users, reseal, rekey, a backup
//! verified, and its own certificate authority made.

use std::io::Write;
use std::process::{Command, Output, Stdio};

use turborel_client::settings::{Options, Settings};
use turborel_client::target::Target;
use turborel_test_support::Scratch;

/// `turboreld` run with `args`, `input` its standard input.
fn program(args: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_turboreld"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    child.wait_with_output().unwrap()
}

/// What `run` wrote to standard output and standard error.
fn said(run: &Output) -> (String, String) {
    (String::from_utf8_lossy(&run.stdout).into_owned(), String::from_utf8_lossy(&run.stderr).into_owned())
}

/// Verifies: [DESIGN] RULES.md D42. `turboreld --version` prints the
/// release. `user add` reads the password from standard input when it is
/// no terminal, and `user list` shows the user. `rekey` writes the
/// database's files again. `reseal` of a table that is not there fails,
/// saying why (SQLCODE -103) after the diagnostics. `--verify-backup` of a
/// target that holds no backup fails, saying why.
#[test]
fn the_commands_run_as_a_process() {
    let version = program(&["--version"], "");
    assert!(version.status.success());
    assert_eq!(said(&version).0.trim_end(), turborel::product());
    let scratch = Scratch::new("turboreld-subcommands");
    let dir = scratch.path("db").display().to_string();
    let added = program(&["--dir", &dir, "user", "add", "ANN", "--owner"], "ann's\n");
    assert!(added.status.success(), "{:?}", said(&added));
    let listed = program(&["--dir", &dir, "user", "list"], "");
    assert!(listed.status.success(), "{:?}", said(&listed));
    assert!(said(&listed).0.contains("ANN"), "{:?}", said(&listed));
    let rekeyed = program(&["--dir", &dir, "rekey"], "");
    assert!(rekeyed.status.success(), "{:?}", said(&rekeyed));
    let resealed = program(&["--dir", &dir, "reseal", "ANN.NOWHERE"], "");
    assert!(!resealed.status.success());
    assert!(said(&resealed).1.contains("\nturboreld: cannot reseal ANN.NOWHERE: SQLCODE -103"), "{:?}", said(&resealed));
    let target = scratch.path("backups").display().to_string();
    let verified = program(&["--verify-backup", &target], "");
    assert!(!verified.status.success());
    assert!(said(&verified).1.lines().last().is_some_and(|l| l.starts_with("turboreld: ")), "{:?}", said(&verified));
}

/// Verifies: [DESIGN] RULES.md D3210, D3215. `tls init` makes the database
/// a certificate authority of its own and a certificate it signs for the
/// loopback, and turns SERVER.TLS on with them, saying where the
/// authority's file is. The server then serves over TLS, and a client
/// that names no `tls_mode`, so `verify-full`, trusting that file,
/// connects as its owner by name or by address. Run again, it refuses,
/// as the files are there. It refuses a database kept in memory. Asked
/// for certificates of no years (RULES.md D3927), it refuses, saying so,
/// and makes no file.
#[test]
fn tls_init_lets_the_first_connection_verify_the_server() {
    let scratch = Scratch::new("turboreld-tls-init");
    let dir = scratch.path("db");
    let at = dir.display().to_string();
    let added = program(&["--dir", &at, "user", "add", "ANN", "--owner"], "ann's\n");
    assert!(added.status.success(), "{:?}", said(&added));
    let none = program(&["--dir", &at, "tls", "init", "--valid-years", "0"], "");
    assert!(
        !none.status.success() && said(&none).1.contains("--valid-years takes a whole number of years from 1, not 0"),
        "{:?}",
        said(&none)
    );
    assert!(turboreld::files(&dir).iter().all(|file| !file.exists()), "no file made");
    let made = program(&["--dir", &at, "tls", "init"], "");
    assert!(made.status.success(), "{:?}", said(&made));
    let [authority, chain, key] = turboreld::files(&dir);
    assert!(said(&made).0.contains(&format!("--tls {}", std::path::absolute(&authority).unwrap().display())), "{:?}", said(&made));
    assert!(chain.exists() && key.exists());
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&key).unwrap().permissions()) & 0o777, 0o600);
    let again = program(&["--dir", &at, "tls", "init"], "");
    assert!(!again.status.success() && said(&again).1.contains("is there already"), "{:?}", said(&again));
    let memory = program(&["--memory", "tls", "init"], "");
    assert!(said(&memory).1.contains("a database kept in a directory"), "{:?}", said(&memory));
    let Ok(turboreld::Command::Serve(config)) = turboreld::parse(&["--dir", &at, "--set", "SERVER.PORT=0"].map(str::to_owned)) else {
        panic!("a server")
    };
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (tell, told) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        turboreld::run(&config, |at| tell.send(at.to_vec()).unwrap(), (async { drop(stopped.await) }, std::future::pending()))
    });
    let port = told.recv().unwrap()[0].rsplit(':').next().unwrap().to_owned();
    for host in ["localhost", "127.0.0.1"] {
        let uri = format!("turborel://ann:ann's@{host}:{port}/?tls_roots={}", authority.display());
        let settings = Settings::resolve_in(&Options::from_uri(&uri).unwrap(), |_| None).unwrap();
        let connection = settings.connect().unwrap();
        assert!(connection.target().is_some_and(Target::is_tls), "{host}");
        assert_eq!(connection.authorization(), "ANN", "{host}");
    }
    stop.send(()).unwrap();
    thread.join().unwrap().unwrap();
}
