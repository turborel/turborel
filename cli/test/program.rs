//! The program, run as a process.

use std::path::Path;
use std::process::{Command, Output};

use turborel::db::Database;

use turborel_cli::{TLS_MODE_VARIABLE, TLS_ROOTS_VARIABLE};

use crate::common::{pki, secured, start};

/// `turborel` run with `args`, in an environment that names no password,
/// mode of TLS or authority, so the test's options alone say each.
fn program(args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_turborel"));
    command.args(args).env_remove(turborel_cli::PASSWORD_VARIABLE).env_remove(TLS_MODE_VARIABLE).env_remove(TLS_ROOTS_VARIABLE);
    command.output().unwrap()
}

/// Verifies: [DESIGN] RULES.md D46, D3213. `turborel --help` prints its
/// usage and succeeds, and `--version` the release. A wrong command line
/// fails, saying why. So does a server not reached, at each of its host's
/// addresses, over plain TCP as asked. So does TLS of the default mode
/// trusting no authority, saying how to trust one or to choose a weaker
/// mode, before any server is reached.
#[test]
fn the_program_prints_its_usage_or_what_is_wrong() {
    let help = program(&["--help"]);
    assert!(help.status.success());
    assert!(String::from_utf8(help.stdout).unwrap().starts_with("usage: turborel"));
    let version = program(&["--version"]);
    assert!(version.status.success());
    assert_eq!(String::from_utf8(version.stdout).unwrap().trim_end(), turborel::product());
    let wrong = program(&["--verbose"]);
    assert!(!wrong.status.success());
    assert!(String::from_utf8(wrong.stderr).unwrap().starts_with("turborel: --verbose is not an option"));
    let unreached = program(&["-p", "1", "-U", "X", "--tls-mode", "disable", "-c", "SELECT 1"]);
    assert!(!unreached.status.success());
    assert!(String::from_utf8(unreached.stderr).unwrap().starts_with("turborel: "));
    // Of a host of more than one address, each address's failure is told.
    let addresses = std::net::ToSocketAddrs::to_socket_addrs(&("localhost", 1)).map_or(0, Iterator::count);
    let each =
        String::from_utf8(program(&["-h", "localhost", "-p", "1", "-U", "X", "--tls-mode", "disable", "-c", "SELECT 1"]).stderr).unwrap();
    assert_eq!(each.matches("cannot connect").count(), addresses, "{each}");
    let untrusting = program(&["-p", "1", "-U", "X", "-c", "SELECT 1"]);
    assert_eq!(untrusting.status.code(), Some(1));
    let told = String::from_utf8(untrusting.stderr).unwrap();
    assert!(told.contains("no certificate authority is trusted") && told.contains("--tls FILE") && told.contains("--tls-mode"), "{told}");
    assert!(!told.contains("cannot connect"), "refused before any server is reached: {told}");
}

/// `turborel` run with `args`, the platform's certificate authorities those
/// of the file `roots`, as the environment's SSL_CERT_FILE names it. So
/// what the platform trusts is the test's, whatever the machine's.
fn trusting(roots: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_turborel"));
    command.args(args).env_remove(turborel_cli::PASSWORD_VARIABLE).env_remove(TLS_MODE_VARIABLE).env_remove(TLS_ROOTS_VARIABLE);
    command.env_remove("SSL_CERT_DIR").env("SSL_CERT_FILE", roots);
    command.output().unwrap()
}

/// Verifies: [DESIGN] RULES.md D26, D46. `--tls-system-roots` trusts the
/// platform's certificate authorities, alone or beside the file `--tls`
/// names. A server whose authority the platform trusts is reached without
/// the file. One whose authority it does not is reached only with it. A
/// platform's store that cannot be read, or holds no certificate, is a
/// failure that says so.
#[test]
fn the_platforms_authorities_are_trusted_when_asked() {
    let (pki, other) = (pki("cli-system-roots"), pki("cli-system-roots-other"));
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap();
    secured(&db, &pki, "REQUIRED");
    let server = start(&db, &[]);
    let port = server.address.port().to_string();
    let line = ["-h", "localhost", "-p", &port, "-U", "X", "--tls-system-roots", "-c", "SELECT K FROM T"];
    let platform = trusting(&pki.authority, &line);
    assert!(platform.status.success(), "{}", String::from_utf8_lossy(&platform.stderr));
    let elsewhere = trusting(&other.authority, &line);
    assert!(!elsewhere.status.success());
    let told = String::from_utf8(elsewhere.stderr).unwrap();
    assert!(told.contains("the TLS handshake failed"), "{told}");
    let authority = pki.authority.display().to_string();
    let beside = trusting(&other.authority, &[&line[..], &["--tls", &authority][..]].concat());
    assert!(beside.status.success(), "{}", String::from_utf8_lossy(&beside.stderr));
    let empty = other.scratch.path("empty.pem");
    std::fs::write(&empty, "").unwrap();
    for (roots, why) in [(other.scratch.path("none.pem"), "cannot trust the platform's"), (empty, "it holds none")] {
        let refused = trusting(&roots, &line);
        assert!(!refused.status.success());
        let told = String::from_utf8(refused.stderr).unwrap();
        assert!(told.contains("cannot trust the platform's certificate authorities") && told.contains(why), "{told}");
    }
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §20.1]; [DESIGN] RULES.md D46,
/// D3211. The program runs its statements over a connection, over TLS of
/// the default mode, `verify-full`, its authority named by `--tls`, shows
/// their results, and exits successfully only if every one succeeded.
#[test]
fn the_program_runs_statements() {
    let pki = pki("cli-program-runs");
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap();
    secured(&db, &pki, "REQUIRED");
    let server = start(&db, &[]);
    let port = server.address.port().to_string();
    let authority = pki.authority.display().to_string();
    let run = program(&["-p", &port, "-U", "X", "--tls", &authority, "-c", "INSERT INTO T VALUES (7)", "-c", "SELECT K FROM T"]);
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    assert!(String::from_utf8(run.stdout).unwrap().ends_with(" 7\n(1 row)\n"));
    let failed = program(&["-p", &port, "-U", "X", "--tls", &authority, "-c", "SELECT K FROM NOWHERE"]);
    assert!(!failed.status.success());
    assert!(String::from_utf8(failed.stderr).unwrap().starts_with("turborel: SQLCODE -"));
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §14.3 GR5a, §20.1 GR2a];
/// [DESIGN] RULES.md D46. A run whose statements succeed but whose commit
/// fails, as the program ends the session, a deferred constraint not
/// satisfied, fails, saying why (SQLSTATE 40002). Nothing is committed.
/// Regression test (R-TEST-7). The program exited successfully, the
/// commit's failure lost.
#[test]
fn a_commit_that_fails_at_the_end_fails_the_run() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE U (K INTEGER UNIQUE DEFERRABLE INITIALLY DEFERRED)").unwrap();
    let server = start(&db, &[]);
    let port = server.address.port().to_string();
    let run =
        program(&["-p", &port, "-U", "X", "--tls-mode", "disable", "-c", "INSERT INTO U VALUES (1)", "-c", "INSERT INTO U VALUES (1)"]);
    assert!(!run.status.success());
    let told = String::from_utf8(run.stderr).unwrap();
    assert!(told.starts_with("turborel: ") && told.contains("40002"), "{told}");
    let session = db.session("X");
    assert!(session.open_cursor("SELECT K FROM U").unwrap().fetch().unwrap().is_none(), "nothing committed");
}

/// Verifies: [DESIGN] RULES.md D44, D46. Ctrl-C (SIGINT) cancels the
/// statement running. The run, not typed, ends there, and fails.
#[cfg(unix)]
#[test]
fn ctrl_c_cancels_the_statement_running() {
    use std::io::{BufRead, BufReader};
    use std::time::{Duration, Instant};
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap();
    // A procedure that never ends, so no machine is fast enough to finish
    // it before Ctrl-C. Each turn reads a row of T, where a cancel is seen.
    let spin = "CREATE PROCEDURE SPIN () READS SQL DATA
         BEGIN
           DECLARE N INTEGER;
           WHILE 1 = 1 DO
             SELECT K INTO N FROM T;
           END WHILE;
         END";
    db.session("X").run(spin).unwrap();
    let server = start(&db, &[]);
    let port = server.address.port().to_string();
    let args =
        ["-p", &port, "-U", "X", "--tls-mode", "disable", "-c", "INSERT INTO T VALUES (1)", "-c", "CALL SPIN()", "-c", "SELECT 1 FROM T"];
    let mut child = Command::new(env!("CARGO_BIN_EXE_turborel"))
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    assert_eq!(line, "OK\n");
    // Ctrl-C until the call is canceled, as one sent before it begins
    // cancels nothing.
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        assert!(Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap().success());
        std::thread::sleep(Duration::from_millis(200));
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "not canceled");
    };
    assert_eq!(status.code(), Some(1));
    let mut err = String::new();
    std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut err).unwrap();
    assert!(err.starts_with("turborel: SQLCODE -920"), "{err}");
    let mut rest = String::new();
    std::io::Read::read_to_string(&mut out, &mut rest).unwrap();
    assert_eq!(rest, "", "the run ended there");
}

/// Verifies: [DESIGN] RULES.md D46, D1148. Ctrl-C (SIGINT) during an import
/// over several connections cancels every job, not the first connection
/// alone. The import stops short of the file's rows, told once, and the
/// run fails.
#[cfg(unix)]
#[test]
fn ctrl_c_cancels_each_job_of_an_import() {
    use std::fmt::Write as _;
    use std::time::{Duration, Instant};
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap();
    let server = start(&db, &[]);
    let scratch = turborel_test_support::Scratch::new("cli-jobs-ctrl-c");
    let path = scratch.path("rows.csv");
    // A row committed at a time, so too many to import before Ctrl-C.
    let all = 300_000_u32;
    let text = (1..=all).fold(String::new(), |mut text, k| {
        writeln!(text, "{k}").unwrap();
        text
    });
    std::fs::write(&path, text).unwrap();
    let port = server.address.port().to_string();
    let file = path.display().to_string();
    let args = ["-p", &port, "-U", "X", "--tls-mode", "disable", "--import", &file, "--table", "T", "--batch", "1", "--jobs", "3"];
    let mut child = Command::new(env!("CARGO_BIN_EXE_turborel"))
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // A session of its own each time, so each sees what is committed.
    let count = || {
        let session = db.session("X");
        let mut counted = session.open_cursor("SELECT COUNT(*) FROM T").unwrap();
        counted.fetch().unwrap().unwrap().iter().map(ToString::to_string).collect::<String>()
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    while count() == "0" {
        assert!(Instant::now() < deadline, "no row imported");
        std::thread::sleep(Duration::from_millis(20));
    }
    let status = loop {
        assert!(Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap().success());
        std::thread::sleep(Duration::from_millis(200));
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "not canceled");
    };
    assert_eq!(status.code(), Some(1));
    let mut err = String::new();
    std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut err).unwrap();
    assert_eq!(err.lines().count(), 1, "told once: {err}");
    assert!(err.starts_with(&format!("turborel: {file}: ")) && (err.contains("-920") || err.contains("Ctrl-C")), "{err}");
    assert_ne!(count(), all.to_string(), "every job stopped");
}
