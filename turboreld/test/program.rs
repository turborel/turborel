//! The `turboreld` program, run from its command line and as a process.
//! It serves a database kept in a directory until told to stop, then
//! closes it.

use std::net::{SocketAddr, TcpListener};
use std::sync::mpsc;

use turborel_client::connection::{self, Trust};
use turboreld::{Command, Config};

use turborel_test_support::Scratch;
#[cfg(unix)]
use turborel_test_support::client::state;
use turborel_test_support::client::{done, rows};
#[cfg(unix)]
use turborel_test_support::server::Raw;

/// The configuration of `line`, a server's, about to be started. The port
/// of the member it names, if any, is let go for it to listen on
/// (`release_own`).
pub(crate) fn config(line: &[String]) -> Config {
    crate::replication::release_own(line);
    match turboreld::parse(line).unwrap() {
        Command::Serve(config) => config,
        Command::Help
        | Command::Version
        | Command::User(..)
        | Command::Reseal(..)
        | Command::Rekey(..)
        | Command::DiscardJournal(..)
        | Command::Alone(..)
        | Command::Backup(..)
        | Command::Tls(..) => {
            panic!("not a server")
        }
    }
}

/// A server running on a thread. It holds where it listens, what stops it
/// once used or dropped, and its outcome once it stops.
pub(crate) type Running = (Vec<String>, tokio::sync::oneshot::Sender<()>, std::thread::JoinHandle<Result<(), String>>);

/// Runs `config` on a thread until the returned sender is used or dropped.
pub(crate) fn running(config: Config) -> Running {
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (tell, told) = mpsc::channel();
    let ready = move |at: &[String]| tell.send(at.to_vec()).unwrap();
    let thread = std::thread::spawn(move || turboreld::run(&config, ready, (async { drop(stopped.await) }, std::future::pending())));
    match told.recv() {
        Ok(at) => (at, stop, thread),
        Err(mpsc::RecvError) => panic!("it stopped before it listened: {:?}", thread.join().unwrap()),
    }
}

/// Verifies: [DESIGN] RULES.md D25, D36, D42, D4103. The program serves
/// the database kept in its directory where its settings say, set from the
/// command line. It listens over TCP at the port the system chose, and over
/// a Unix socket too, on Windows a named pipe. Told to stop, it closes the
/// database cleanly. Run again with only where it listens given, as that is
/// the node's and kept nowhere, it trusts this machine's clients as the
/// setting kept says. It serves what was committed, its files as the
/// settings fixed at its creation say. They go through LZ4 and
/// AES-256-GCM, which it registers, the key from `--keys`, as T's rows do.
/// Without the key it is refused. A fixed setting given again otherwise is
/// refused, saying why, and the same value taken. Its diagnostics are lines
/// appended to the file `--log` names.
#[test]
fn the_program_serves_a_kept_database_until_told_to_stop() {
    let scratch = Scratch::new("program");
    let dir = scratch.path("db").display().to_string();
    let mut line = vec!["--dir".into(), dir.clone(), "--set".into(), "SERVER.PORT=0".into(), "--set".into(), "SERVER.WORKERS=2".into()];
    // A client of this machine trusted, as SERVER.TRUST_LOCAL is not by default.
    line.extend(["--set".into(), "SERVER.TRUST_LOCAL=ON".into()]);
    let keys = scratch.path("keys");
    std::fs::create_dir_all(&keys).unwrap();
    std::fs::write(keys.join("MASTER"), "ab".repeat(32)).unwrap();
    let keys = keys.display().to_string();
    line.extend(["--set".into(), "STORAGE.PAGE_BYTES=16384".into(), "--set".into(), "STORAGE.ENCODINGS=lz4,aes-256-gcm:MASTER".into()]);
    line.extend(["--keys".into(), keys.clone()]);
    let log = scratch.path("log");
    line.extend(["--log".into(), log.display().to_string()]);
    if cfg!(any(unix, windows)) {
        line.extend(["--set".into(), format!("SERVER.SOCKET={}", scratch.socket("s").display())]);
    }
    // Where it listens, the node's, given at each start.
    let mut listen = vec!["--set".to_owned(), "SERVER.PORT=0".to_owned()];
    if cfg!(any(unix, windows)) {
        listen.extend(["--set".into(), format!("SERVER.SOCKET={}", scratch.socket("s").display())]);
    }
    let (at, stop, thread) = running(config(&line));
    assert_eq!(at.len(), if cfg!(any(unix, windows)) { 2 } else { 1 }, "{at:?}");
    let address: SocketAddr = at[0].parse().unwrap();
    let mut c = connection::connect(address, "X", &mut Trust).unwrap();
    let made = c.query("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER UNIQUE) WITH (ENCODINGS = 'LZ4,AES-256-GCM:MASTER')");
    assert_eq!(done(&made.unwrap()), 0, "indexed: the files are encrypted too");
    assert_eq!(done(&c.query("INSERT INTO T VALUES (7)").unwrap()), 0);
    c.terminate().unwrap();
    #[cfg(any(unix, windows))]
    {
        let mut local = connection::connect_local(&scratch.socket("s"), "X", &mut Trust).unwrap();
        assert_eq!(rows(&local.query("SELECT K FROM T").unwrap()), ["7"]);
        local.terminate().unwrap();
    }
    stop.send(()).unwrap();
    thread.join().unwrap().unwrap();
    let told = std::fs::read_to_string(&log).unwrap();
    assert!(told.contains(r#""event":"opened","how":"created""#) && told.contains(r#""event":"closed""#), "{told}");
    let without =
        turboreld::run(&config(&["--dir".into(), dir.clone()]), |_| panic!("not ready"), (async {}, std::future::pending())).unwrap_err();
    assert!(without.contains("cannot open") && without.contains("--keys"), "{without}");
    let changed = config(&["--dir".into(), dir.clone(), "--keys".into(), keys.clone(), "--set".into(), "STORAGE.PAGE_BYTES=4096".into()]);
    let refused = turboreld::run(&changed, |_| panic!("not ready"), (async {}, std::future::pending())).unwrap_err();
    // As the Operator's Guide shows it, of a database made with 16384.
    let fixed = "SQLCODE -910 (SQLSTATE TB910): the database was created with STORAGE.PAGE_BYTES = 16384, fixed then: it cannot be 4096";
    assert_eq!(refused, format!("cannot open {dir}: {fixed}"));
    let mut same = vec!["--dir".into(), dir.clone(), "--keys".into(), keys.clone(), "--set".into(), "STORAGE.PAGE_BYTES=16384".into()];
    same.extend(listen.iter().cloned());
    let same = config(&same);
    let (_, stop, thread) = running(same);
    drop(stop);
    thread.join().unwrap().unwrap();
    let mut again = vec!["--dir".into(), dir, "--keys".into(), keys];
    again.extend(listen);
    let (at, stop, thread) = running(config(&again));
    assert_eq!(at.len(), if cfg!(any(unix, windows)) { 2 } else { 1 }, "kept: {at:?}");
    let mut c = connection::connect(at[0].parse::<SocketAddr>().unwrap(), "X", &mut Trust).unwrap();
    assert_eq!(rows(&c.query("SELECT K FROM T").unwrap()), ["7"]);
    let page = "SELECT TRIM(SETTING_VALUE) FROM INFORMATION_SCHEMA.SETTINGS WHERE SETTING_NAME = 'STORAGE.PAGE_BYTES'";
    assert_eq!(rows(&c.query(page).unwrap()), ["16384"]);
    let encodings = "SELECT TRIM(SETTING_VALUE) FROM INFORMATION_SCHEMA.SETTINGS WHERE SETTING_NAME = 'STORAGE.ENCODINGS'";
    assert_eq!(rows(&c.query(encodings).unwrap()), ["LZ4,AES-256-GCM:MASTER"]);
    c.terminate().unwrap();
    drop(stop);
    thread.join().unwrap().unwrap();
}

/// Verifies: [DESIGN] RULES.md D40, D42. On Unix, SIGHUP opens the `--log`
/// file again, as a log rotation asks once it has moved the file away. The
/// lines before go to the file moved, and those after to a new one at the
/// path. The server goes on, then stops cleanly when told. The rotation is
/// done as soon as the program says it listens, as a supervisor may.
/// SIGHUP is heard by then, and `listening` is told in the file moved,
/// `stopping` in the new one. The program runs as a process of its own,
/// so it hears only the signals sent it.
///
/// Regression test (R-TEST-7): SIGHUP ended the server uncleanly, and the
/// log was never opened again. Regression test (R-TEST-7): the program was
/// ready before it told `listening`, so a rotation then put that line in
/// the new file. Regression test (R-TEST-7): a connection refused could
/// still be counted as the server stopped, after its client saw it
/// closed. Regression test (R-TEST-7): served on a thread of the tests'
/// process, the server heard the SIGHUP another test sent that process
/// before the file was moved. Its writer, behind under load, opened the
/// file again only after the move, so `listening` went to the new file.
#[cfg(unix)]
#[test]
fn sighup_opens_the_log_again() {
    use std::io::{BufRead, BufReader};
    let scratch = Scratch::new("program-sighup");
    let (log, moved) = (scratch.path("log"), scratch.path("log.1"));
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_turboreld"))
        .args(["--memory", "--set", "SERVER.PORT=0", "--log", &log.display().to_string()])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id().to_string();
    let signal = |name: &str| assert!(std::process::Command::new("kill").args([name, &pid]).status().unwrap().success());
    // Kept to the end, so what the program says after is not written to a
    // pipe closed.
    let mut said = BufReader::new(child.stderr.take().unwrap()).lines().map(Result::unwrap);
    let at = said.find_map(|l| l.strip_prefix("turboreld: listening at ").map(str::to_owned)).unwrap();
    std::fs::rename(&log, &moved).unwrap();
    signal("-HUP");
    // Opened again by the sink's thread, as the signal is heard.
    let reopened = (0..10_000_u32).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(1));
        log.exists()
    });
    assert!(reopened, "a new log at the path");
    // It is alive, and answers, refusing trust, which it is not set to take.
    // Its place is given back before the client sees the connection closed.
    let mut raw = Raw(std::net::TcpStream::connect(at.parse::<SocketAddr>().unwrap()).unwrap());
    assert_eq!(state(&raw.hello_refused("X")).0, "28000");
    signal("-TERM");
    assert!(child.wait().unwrap().success());
    drop(said);
    let rotated = std::fs::read_to_string(&moved).unwrap();
    let after = std::fs::read_to_string(&log).unwrap();
    // Told short, so a gate's log keeps the whole message.
    let told = || format!("the file moved ends {:?}; the new one {:?}", last_lines(&rotated), last_lines(&after));
    assert!(rotated.contains(&format!(r#""event":"listening","addresses":["{at}"]"#)), "{}", told());
    assert!(!rotated.contains(r#""event":"stopping""#), "{}", told());
    assert!(after.contains(r#""event":"stopping","connections":0"#) && !after.contains(r#""event":"listening""#), "{}", told());
}

/// The last three lines of `text`, each cut to its first 120 characters.
#[cfg(unix)]
fn last_lines(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    lines.iter().skip(lines.len().saturating_sub(3)).map(|line| line.chars().take(120).collect()).collect()
}

/// Verifies: [DESIGN] RULES.md D40, D42. On Unix, SIGHUP takes the
/// server's TLS certificate and key again, renewed in place in their
/// files. The connections after are secured by the new ones. Files that
/// cannot be taken keep the ones there were, told in the log.
#[cfg(unix)]
#[test]
fn sighup_takes_tls_again() {
    use turborel_test_support::tls::pki;
    let (old, new) = (pki("program-tls"), pki("program-tls-new"));
    let log = old.scratch.path("log");
    let (chain, key) = (format!("SERVER.TLS_CERTIFICATE={}", old.chain.display()), format!("SERVER.TLS_KEY={}", old.key.display()));
    let log_at = log.display().to_string();
    let line = [
        "--memory",
        "--set",
        "SERVER.PORT=0",
        "--set",
        "SERVER.LOGIN_DELAY_MS=0",
        "--set",
        "SERVER.TLS=ON",
        "--set",
        &chain,
        "--set",
        &key,
        "--log",
        &log_at,
    ];
    let (at, stop, thread) = running(config(&line.map(str::to_owned)));
    let address: SocketAddr = at[0].parse().unwrap();
    // Trust is not taken, so a refusal of credentials (28000) is a handshake
    // done. A certificate not trusted is a connection failed (08006).
    let reached = |authority: &std::path::Path| {
        let config = turborel_client::tls::trusting(authority).unwrap();
        turborel_client::tls::connect(address, ("localhost", &config), "x", &mut Trust).err().unwrap().sqlstate
    };
    assert_eq!(reached(&old.authority), "28000");
    std::fs::copy(&new.chain, &old.chain).unwrap();
    std::fs::copy(&new.key, &old.key).unwrap();
    let hup = || assert!(std::process::Command::new("kill").args(["-HUP", &std::process::id().to_string()]).status().unwrap().success());
    hup();
    let renewed = (0..10_000_u32).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(1));
        reached(&new.authority) == "28000"
    });
    assert!(renewed, "secured by the new certificate");
    std::fs::write(&old.chain, b"").unwrap();
    hup();
    let told = (0..10_000_u32).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(1));
        std::fs::read_to_string(&log).unwrap_or_default().contains(r#""event":"tls_reload_failed""#)
    });
    assert!(told, "a failed reload told");
    assert_eq!(reached(&new.authority), "28000", "the one there was kept");
    stop.send(()).unwrap();
    thread.join().unwrap().unwrap();
    assert!(std::fs::read_to_string(&log).unwrap().contains(r#""event":"tls_reloaded""#));
}

/// Verifies: [DESIGN] RULES.md D2520, D3070. On Linux, SIGHUP has the
/// server count again the processors it may run on, so the default of
/// SERVER.WORKERS follows an affinity given every thread of the process,
/// narrowed to two processors while it runs, eight workers, and widened
/// again, the count before. It is set by `taskset -a` on the process, as
/// an operator does, and tried again when a thread of another test ends
/// while `taskset` walks them. A thread held to one processor is placed, not
/// counted, so the narrowing takes two (D3070). A machine of fewer than
/// three processors, or without `taskset`, has no affinity to narrow so,
/// and the unit tests count simulated ones instead.
#[cfg(target_os = "linux")]
#[test]
fn sighup_counts_the_processors_again() {
    let pid = std::process::id().to_string();
    let once = |list: &str| std::process::Command::new("taskset").args(["-a", "-p", "-c", list, &pid]).output();
    let affinity = |list: &str| (0..100).any(|_| once(list).is_ok_and(|o| o.status.success()));
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let before = status.lines().find_map(|l| l.strip_prefix("Cpus_allowed_list:")).unwrap().trim().to_owned();
    let each: Vec<String> = before
        .split(',')
        .flat_map(|part| {
            let (first, last) = part.split_once('-').unwrap_or((part, part));
            first.parse::<usize>().unwrap()..=last.parse::<usize>().unwrap()
        })
        .map(|n| n.to_string())
        .collect();
    if each.len() < 3 || !affinity(&before) {
        return;
    }
    let line = ["--memory", "--set", "SERVER.PORT=0", "--set", "SERVER.TRUST_LOCAL=ON"];
    let (at, stop, thread) = running(config(&line.map(str::to_owned)));
    let mut c = connection::connect(at[0].parse::<SocketAddr>().unwrap(), "X", &mut Trust).unwrap();
    let workers = "SELECT TRIM(DEFAULT_VALUE) FROM INFORMATION_SCHEMA.SETTINGS WHERE SETTING_NAME = 'SERVER.WORKERS'";
    let mut default = || rows(&c.query(workers).unwrap()).concat();
    let first = default();
    let hup = || assert!(std::process::Command::new("kill").args(["-HUP", &pid]).status().unwrap().success());
    let mut becomes = |want: &str| {
        hup();
        (0..10_000_u32).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(1));
            default() == want
        })
    };
    assert!(affinity(&each[..2].join(",")));
    let narrowed = becomes("8");
    assert!(affinity(&before));
    let widened = becomes(&first);
    assert!(narrowed && widened, "eight workers on two processors, then {first} again");
    c.terminate().unwrap();
    stop.send(()).unwrap();
    thread.join().unwrap().unwrap();
}

/// Verifies: [DESIGN] RULES.md D36, D42. The program stops, saying why,
/// when it cannot open its database, set a setting, listen at its address
/// or at its socket, or open its log, or is set to listen nowhere. It
/// serves nothing then.
#[test]
fn the_program_says_why_it_cannot_serve() {
    let scratch = Scratch::new("program-fails");
    let file = scratch.path("file");
    std::fs::write(&file, b"not a database").unwrap();
    let line = |more: &[&str]| more.iter().map(|s| (*s).to_owned()).collect::<Vec<String>>();
    let ready = |_: &[String]| panic!("not ready");
    let failed =
        turboreld::run(&config(&line(&["--dir", &file.display().to_string()])), ready, (async {}, std::future::pending())).unwrap_err();
    assert!(failed.contains("cannot open"), "{failed}");
    let failed =
        turboreld::run(&config(&line(&["--memory", "--set", "SERVER.PORT=70000"])), ready, (async {}, std::future::pending())).unwrap_err();
    assert!(failed.contains("cannot set SERVER.PORT"), "{failed}");
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = format!("SERVER.PORT={}", taken.local_addr().unwrap().port());
    let failed = turboreld::run(&config(&line(&["--memory", "--set", &port])), ready, (async {}, std::future::pending())).unwrap_err();
    assert!(failed.contains("cannot listen"), "{failed}");
    let failed =
        turboreld::run(&config(&line(&["--memory", "--set", "SERVER.HOST="])), ready, (async {}, std::future::pending())).unwrap_err();
    assert!(failed.contains("nowhere"), "{failed}");
    let socket = format!("SERVER.SOCKET={}", file.display());
    let failed = turboreld::run(&config(&line(&["--memory", "--set", &socket])), ready, (async {}, std::future::pending())).unwrap_err();
    assert!(failed.contains(if cfg!(any(unix, windows)) { "cannot listen" } else { "not on this platform" }), "{failed}");
    let nowhere = scratch.path("no/such/dir/log").display().to_string();
    let failed = turboreld::run(&config(&line(&["--memory", "--log", &nowhere])), ready, (async {}, std::future::pending())).unwrap_err();
    assert!(failed.contains("cannot open the log"), "{failed}");
}

/// Verifies: [DESIGN] RULES.md D42. `turboreld --help` prints its usage
/// and succeeds. A wrong command line fails, saying why.
#[test]
fn the_program_prints_its_usage_or_what_is_wrong() {
    let program = env!("CARGO_BIN_EXE_turboreld");
    let help = std::process::Command::new(program).arg("--help").output().unwrap();
    assert!(help.status.success());
    assert!(String::from_utf8(help.stdout).unwrap().contains("SERVER.PORT"));
    let wrong = std::process::Command::new(program).arg("--verbose").output().unwrap();
    assert!(!wrong.status.success());
    assert!(String::from_utf8(wrong.stderr).unwrap().contains("turboreld: --verbose is not an option"));
}

/// Verifies: [DESIGN] RULES.md D36, D42. `--memory` keeps the database in
/// memory, created in no directory, so a setting fixed at creation is
/// refused, saying why, as the Operator's Guide shows it, and the server
/// does not start. Regression test (R-TEST-7): it was taken, and did
/// nothing.
#[test]
fn a_database_in_memory_is_given_no_setting_fixed_at_creation() {
    let given = config(&["--memory".into(), "--set".into(), "STORAGE.PAGE_BYTES=4096".into()]);
    let refused = turboreld::run(&given, |_| panic!("not ready"), (async {}, std::future::pending())).unwrap_err();
    let expected =
        "cannot set STORAGE.PAGE_BYTES: it is fixed when a database is created in its directory, and --memory keeps it in memory";
    assert_eq!(refused, expected);
}

/// Verifies: [DESIGN] RULES.md D42, D36. The usage names each setting of
/// the server's own, as the server declares them.
/// Regression test (R-TEST-7): SERVER.MAX_STATEMENTS was not named.
#[test]
fn the_usage_names_every_setting_of_the_server() {
    let db = turborel::db::Database::new();
    turborel_server::server::Server::new(db.clone()).unwrap();
    let names: Vec<String> =
        db.settings().unwrap().into_iter().map(|l| l.definition.name.clone()).filter(|n| n.starts_with("SERVER.")).collect();
    assert!(names.len() > 10, "{names:?}");
    for name in names {
        assert!(turboreld::USAGE.contains(&format!("  {name} ")), "{name} is not in the usage");
    }
}

/// Verifies: [DESIGN] RULES.md D42. The program is ready only once what
/// stops it has been polled, as `turboreld::signalled` hears SIGTERM from
/// its first poll. So a signal sent as soon as it says where it listens
/// stops it cleanly.
/// Regression test (R-TEST-7): it was ready first, and a SIGTERM sent at
/// once, before its handler was set, ended the process uncleanly, or, set
/// but not yet listened for, was lost, and the program served on.
#[test]
fn the_program_hears_what_stops_it_before_it_is_ready() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let polled = Arc::new(AtomicBool::new(false));
    let heard = Arc::clone(&polled);
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (tell, told) = mpsc::channel();
    let served = config(&["--memory", "--set", "SERVER.PORT=0"].map(str::to_owned));
    let thread = std::thread::spawn(move || {
        let hearing = async move {
            heard.store(true, Ordering::SeqCst);
            drop(stopped.await);
        };
        turboreld::run(&served, |_| tell.send(polled.load(Ordering::SeqCst)).unwrap(), (hearing, std::future::pending()))
    });
    assert!(told.recv().unwrap(), "what stops it polled before it is ready");
    stop.send(()).unwrap();
    thread.join().unwrap().unwrap();
}

/// Verifies: [DESIGN] RULES.md D42. `turboreld` serves until SIGTERM, then
/// stops cleanly. Its client, in an open transaction, is cut off, and the
/// program exits successfully. A database kept nowhere has nothing to
/// close.
#[cfg(unix)]
#[test]
fn the_program_stops_cleanly_when_terminated() {
    use std::io::{BufRead, BufReader};
    let program = env!("CARGO_BIN_EXE_turboreld");
    let mut child = std::process::Command::new(program)
        .args(["--memory", "--set", "SERVER.PORT=0", "--set", "SERVER.TRUST_LOCAL=ON"])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // The diagnostics, lines of JSON, come first on standard error.
    let said = BufReader::new(child.stderr.take().unwrap()).lines().map(Result::unwrap).find(|l| l.starts_with("turboreld: listening at "));
    let said = said.unwrap();
    let at = said.trim().strip_prefix("turboreld: listening at ").unwrap();
    let mut c = connection::connect(at.parse::<SocketAddr>().unwrap(), "X", &mut Trust).unwrap();
    assert_eq!(done(&c.query("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap()), 0);
    assert_eq!(done(&c.query("INSERT INTO T VALUES (1)").unwrap()), 0);
    let killed = std::process::Command::new("kill").args(["-TERM", &child.id().to_string()]).status().unwrap();
    assert!(killed.success());
    assert!(child.wait().unwrap().success());
    assert_eq!(state(&c.query("SELECT K FROM T").unwrap_err()).0, "08006", "cut off as it stopped");
}

/// How many `setting_changed` lines of `told` name each of `names`.
fn told_changed(told: &str, names: &[&str]) -> Vec<usize> {
    let count = |name: &&str| told.lines().filter(|l| l.contains(&format!(r#""event":"setting_changed","name":"{name}""#))).count();
    names.iter().map(count).collect()
}

/// Verifies: [DESIGN] RULES.md D40, D36, D57. Each `--set` is told once as
/// `setting_changed` as the program starts, whether the setting is read as
/// the database opens, as SERVER.HOST and SERVER.PORT are, and set again
/// over its definitions then, or set once it is open, as
/// SERVER.IDLE_TIMEOUT_MS is. Started again with the same values, the one
/// kept with the database is set to the value it has and not told, and
/// those read as it opens are told once more, as changed from their
/// defaults before it opened.
///
/// Regression test (R-TEST-7): a setting read as the database opens was
/// told twice, as given and as set again when the database opened.
#[test]
fn each_setting_given_is_told_once_as_the_program_starts() {
    let scratch = Scratch::new("program-told-once");
    let (dir, log) = (scratch.path("db").display().to_string(), scratch.path("log"));
    let given = ["SERVER.HOST=localhost", "SERVER.PORT=0", "SERVER.IDLE_TIMEOUT_MS=60000"];
    let mut line = vec!["--dir".to_owned(), dir, "--log".into(), log.display().to_string()];
    line.extend(given.iter().flat_map(|g| ["--set".to_owned(), (*g).to_owned()]));
    let names = ["SERVER.HOST", "SERVER.PORT", "SERVER.IDLE_TIMEOUT_MS"];
    for expected in [[1, 1, 1], [2, 2, 1]] {
        let (_, stop, thread) = running(config(&line));
        stop.send(()).unwrap();
        thread.join().unwrap().unwrap();
        let told = std::fs::read_to_string(&log).unwrap();
        assert_eq!(told_changed(&told, &names), expected, "{told}");
    }
}
