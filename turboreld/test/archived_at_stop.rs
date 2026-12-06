//! The archive at a clean stop of the program (RULES.md D4150, D4151). A
//! database backed up, a row committed after, and stopped cleanly with
//! ARCHIVE.MODE ON archives that row's records before it reports closed,
//! though ARCHIVE.TIMEOUT_MS is ten minutes. So a restore of the backup
//! through the archive holds every commit, whether the program was
//! stopped by SIGTERM, by its own stop, or the database closed by CLOSE
//! DATABASE. A target out of reach holds the stop no longer than
//! SERVER.SHUTDOWN_TIMEOUT_MS, and the event log tells the archive behind.

use std::io::Cursor;
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::sync::mpsc;

use turborel_client::connection::{self, Connection, Trust};
use turborel_client::told::Offer;
use turborel_test_support::Scratch;
use turborel_test_support::client::{done, rows};
use turboreld::{Command, UserCommand};

/// The settings of the issue's command line, archiving into `target`.
fn archiving(target: &Path) -> String {
    format!(
        "--set SERVER.PORT=0 --set SERVER.TRUST_LOCAL=ON --set ARCHIVE.MODE=ON --set ARCHIVE.TARGET=dir:{} --set ARCHIVE.TIMEOUT_MS=600000",
        target.display()
    )
}

/// The command of `line`, its words split at spaces.
fn parsed(line: &str) -> Command {
    turboreld::parse(&line.split_whitespace().map(str::to_owned).collect::<Vec<_>>()).unwrap()
}

/// Makes the database kept in `dir`, its owner X, trusting clients of this
/// machine, as a database a server lists beside its own is trusted by its
/// own setting.
fn made(dir: &Path) {
    let line = format!("--dir {} --set SERVER.PASSWORD_ITERATIONS=10000 --set SERVER.TRUST_LOCAL=ON user add X --owner", dir.display());
    let Command::User(config, _) = parsed(&line) else { panic!("a user's command") };
    let add = UserCommand::Add { name: "X".into(), owner: true };
    turboreld::run_user(&config, &add, (&mut Cursor::new(&b"pw\n"[..]), &mut Vec::new())).unwrap();
}

/// The issue's steps at `c`: table T made with row 1, a backup to
/// `target`, and row 2 committed after it.
fn backed_up_then_committed(c: &mut Connection<TcpStream>, target: &Path) {
    let backup = format!("BACKUP DATABASE TO 'dir:{}'", target.display());
    for sql in ["CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (ID INTEGER)", "INSERT INTO T VALUES (1)", "COMMIT", &backup] {
        assert_eq!(done(&c.query(sql).unwrap()), 0, "{sql}");
    }
    assert_eq!(done(&c.query("INSERT INTO T VALUES (2)").unwrap()), 0);
    assert_eq!(done(&c.query("COMMIT").unwrap()), 0);
}

/// Serves `line` on a thread until the returned sender is used, and
/// returns where it listens.
fn serving(line: &str) -> (SocketAddr, tokio::sync::oneshot::Sender<()>, std::thread::JoinHandle<Result<(), String>>) {
    let Command::Serve(config) = parsed(line) else { panic!("a server") };
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (tell, told) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        turboreld::run(&config, |at| tell.send(at.to_vec()).unwrap(), (async { drop(stopped.await) }, std::future::pending()))
    });
    (told.recv().unwrap()[0].parse().unwrap(), stop, thread)
}

/// Restores the newest backup at `target` into `back` through the archive
/// there, and returns the line the restore wrote and the ids of X.T the
/// database restored holds.
fn restored(back: &Path, target: &Path) -> (String, Vec<String>) {
    let line = format!("--dir {} --restore {} --archive {}", back.display(), target.display(), target.display());
    let Command::Backup(config, command) = parsed(&line) else { panic!("a backup's command") };
    let mut out = Vec::new();
    turboreld::run_backup(&config, &command, &mut out).unwrap();
    let (at, stop, thread) = serving(&format!("--dir {} --set SERVER.PORT=0 --set SERVER.TRUST_LOCAL=ON", back.display()));
    let mut c = connection::connect(at, "X", &mut Trust).unwrap();
    let ids = rows(&c.query("SELECT ID FROM X.T ORDER BY ID").unwrap());
    c.terminate().unwrap();
    stop.send(()).unwrap();
    thread.join().unwrap().unwrap();
    (String::from_utf8(out).unwrap(), ids)
}

/// Whether the event log `told` tells `event` before `closed`.
fn told_before_closed(told: &str, event: &str) -> bool {
    let at = |e: &str| told.lines().position(|l| l.contains(&format!(r#""event":"{e}""#)));
    matches!((at(event), at("closed")), (Some(a), Some(c)) if a < c)
}

/// The program at `dir`, run with `settings`, its diagnostics read from
/// standard error, and where it listens.
#[cfg(unix)]
struct Process {
    child: std::process::Child,
    lines: mpsc::Receiver<String>,
    at: SocketAddr,
}

#[cfg(unix)]
impl Process {
    /// Starts the program serving `dir` with `settings`, once it listens.
    fn started(dir: &Path, settings: &str) -> Process {
        use std::io::{BufRead, BufReader};
        let mut args = vec!["--dir".to_owned(), dir.display().to_string()];
        args.extend(settings.split_whitespace().map(str::to_owned));
        let mut child =
            std::process::Command::new(env!("CARGO_BIN_EXE_turboreld")).args(&args).stderr(std::process::Stdio::piped()).spawn().unwrap();
        let (tell, lines) = mpsc::channel();
        let stderr = child.stderr.take().unwrap();
        std::thread::spawn(move || BufReader::new(stderr).lines().map_while(Result::ok).for_each(|l| drop(tell.send(l))));
        let said = lines.iter().find(|l| l.starts_with("turboreld: listening at ")).unwrap();
        let at = said.trim().strip_prefix("turboreld: listening at ").unwrap().parse().unwrap();
        Process { child, lines, at }
    }

    /// Sends it SIGTERM, waits for it to exit successfully, and returns
    /// what it told and how long it took.
    fn terminated(mut self) -> (String, std::time::Duration) {
        let began = std::time::Instant::now();
        let killed = std::process::Command::new("kill").args(["-TERM", &self.child.id().to_string()]).status().unwrap();
        assert!(killed.success());
        assert!(self.child.wait().unwrap().success());
        let took = began.elapsed();
        (self.lines.iter().collect::<Vec<_>>().join("\n"), took)
    }
}

/// Verifies: [EXTENSION] RULES.md D4150, D164. The issue's steps. The
/// program serves a database archiving with ARCHIVE.TIMEOUT_MS of ten
/// minutes. Row 1 is committed, the database backed up, row 2 committed,
/// and the program sent SIGTERM. It exits successfully, its event log
/// telling `archived_at_stop` before `closed`, and a restore of the
/// backup through the archive holds rows 1 and 2.
///
/// Regression test (R-TEST-7). The stop archived nothing, so the restore
/// replayed one record and held row 1 alone.
#[cfg(unix)]
#[test]
fn a_restore_after_sigterm_holds_every_commit() {
    let scratch = Scratch::new("turboreld-archive-sigterm");
    let (dir, target) = (scratch.path("db"), scratch.path("t"));
    made(&dir);
    let program = Process::started(&dir, &archiving(&target));
    let mut c = connection::connect(program.at, "X", &mut Trust).unwrap();
    backed_up_then_committed(&mut c, &target);
    c.terminate().unwrap();
    let (told, _) = program.terminated();
    assert!(told_before_closed(&told, "archived_at_stop"), "{told}");
    let (line, ids) = restored(&scratch.path("r"), &target);
    assert_eq!(ids, ["1", "2"], "{line}");
}

/// Verifies: [EXTENSION] RULES.md D4150, D42. The issue's steps, the
/// program stopped by its own stop, as a second signal or a host program
/// stops it. The event log tells `archived_at_stop` before `closed`, and
/// a restore through the archive holds rows 1 and 2.
#[test]
fn a_restore_after_the_program_s_own_stop_holds_every_commit() {
    let scratch = Scratch::new("turboreld-archive-stop");
    let (dir, target, log) = (scratch.path("db"), scratch.path("t"), scratch.path("log"));
    made(&dir);
    let (at, stop, thread) = serving(&format!("--dir {} {} --log {}", dir.display(), archiving(&target), log.display()));
    let mut c = connection::connect(at, "X", &mut Trust).unwrap();
    backed_up_then_committed(&mut c, &target);
    c.terminate().unwrap();
    stop.send(()).unwrap();
    thread.join().unwrap().unwrap();
    let told = std::fs::read_to_string(&log).unwrap();
    assert!(told_before_closed(&told, "archived_at_stop"), "{told}");
    assert_eq!(restored(&scratch.path("r"), &target).1, ["1", "2"]);
}

/// Verifies: [EXTENSION] RULES.md D4150, D1551. The program serves SALES
/// beside its own database. SALES's owner sets it archiving with
/// ARCHIVE.TIMEOUT_MS of ten minutes and takes the issue's steps, and the
/// default's owner closes it by CLOSE DATABASE. While the program still
/// serves, a restore of SALES's backup through its archive holds rows 1
/// and 2.
#[test]
fn a_restore_after_close_database_holds_every_commit() {
    let scratch = Scratch::new("turboreld-archive-close");
    let (home, sales, target) = (scratch.path("home"), scratch.path("sales"), scratch.path("t"));
    made(&home);
    made(&sales);
    let line = format!(
        "--dir {} --set SERVER.PORT=0 --set SERVER.TRUST_LOCAL=ON --set SERVER.DATABASES=SALES={}",
        home.display(),
        sales.display()
    );
    let (at, stop, thread) = serving(&line);
    let to = |name: Option<&str>| {
        let offer = name.map_or_else(Offer::default, |n| Offer::default().database(n));
        let mut c = Connection::open_offering(TcpStream::connect(at).unwrap(), ("X", &mut Trust), offer).unwrap();
        c.set_autocommit(true);
        c
    };
    let mut s = to(Some("SALES"));
    let settings = [
        format!("SET DATABASE ARCHIVE.TARGET = 'dir:{}'", target.display()),
        "SET DATABASE ARCHIVE.TIMEOUT_MS = 600000".to_owned(),
        "SET DATABASE ARCHIVE.MODE = 'ON'".to_owned(),
    ];
    for sql in &settings {
        assert_eq!(done(&s.query(sql).unwrap()), 0, "{sql}");
    }
    backed_up_then_committed(&mut s, &target);
    drop(s.terminate());
    assert_eq!(done(&to(None).query("CLOSE DATABASE SALES").unwrap()), 0);
    assert_eq!(restored(&scratch.path("r"), &target).1, ["1", "2"]);
    stop.send(()).unwrap();
    thread.join().unwrap().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D4151. The program serves a database
/// archiving with ARCHIVE.TIMEOUT_MS of ten minutes and
/// SERVER.SHUTDOWN_TIMEOUT_MS of a second. A row is committed, and its
/// archive's directory made a file, so the target is out of reach. Sent
/// SIGTERM, the program exits successfully within seconds, not minutes,
/// its event log telling `archive_behind` before `closed`.
#[cfg(unix)]
#[test]
fn a_stop_with_its_archive_out_of_reach_is_bounded_and_told() {
    let scratch = Scratch::new("turboreld-archive-unreachable");
    let (dir, target) = (scratch.path("db"), scratch.path("t"));
    made(&dir);
    let program = Process::started(&dir, &format!("{} --set SERVER.SHUTDOWN_TIMEOUT_MS=1000", archiving(&target)));
    let mut c = connection::connect(program.at, "X", &mut Trust).unwrap();
    for sql in ["CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (ID INTEGER)", "INSERT INTO T VALUES (1)", "COMMIT"] {
        assert_eq!(done(&c.query(sql).unwrap()), 0, "{sql}");
    }
    c.terminate().unwrap();
    if target.exists() {
        std::fs::rename(&target, scratch.path("t-away")).unwrap();
    }
    std::fs::write(&target, b"no directory").unwrap();
    let (told, took) = program.terminated();
    assert!(took < std::time::Duration::from_secs(30), "{took:?}");
    assert!(told_before_closed(&told, "archive_behind"), "{told}");
}
