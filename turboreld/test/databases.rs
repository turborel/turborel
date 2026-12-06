//! The databases `turboreld` serves beside its own, each opened from the
//! directory SERVER.DATABASES gives it (RULES.md D1551, D1552). Each is
//! its own: its users, settings and log lines, its backups, and its
//! recovery, which may fail while the others are served.

use std::io::Cursor;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use turborel_client::connection::{self, Connection, Trust};
use turborel_client::told::Offer;
use turborel_test_support::Scratch;
use turborel_test_support::client::{done, rows, state};
use turboreld::{BackupCommand, Command, UserCommand};

mod replicated;

/// The configuration and command of the command line `line`, its words
/// split at spaces.
fn parsed(line: &str) -> Command {
    turboreld::parse(&line.split_whitespace().map(str::to_owned).collect::<Vec<_>>()).unwrap()
}

/// Makes the database kept in `dir`, its owner X, trusting clients of this
/// machine, as `turboreld --dir DIR user add X --owner` does.
fn made(dir: &Path) {
    let line = format!("--dir {} --set SERVER.PASSWORD_ITERATIONS=10000 --set SERVER.TRUST_LOCAL=ON user add X --owner", dir.display());
    let Command::User(config, _) = parsed(&line) else { panic!("a user's command") };
    let add = UserCommand::Add { name: "X".into(), owner: true };
    turboreld::run_user(&config, &add, (&mut Cursor::new(&b"pw\n"[..]), &mut Vec::new())).unwrap();
}

/// Every file under `dir` written over, so no recovery reads it.
fn damaged(dir: &Path) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            damaged(&path);
        } else {
            let length = usize::try_from(std::fs::metadata(&path).unwrap().len()).unwrap();
            std::fs::write(&path, vec![0xA5_u8; length.max(64)]).unwrap();
        }
    }
}

/// A server running on a thread, where it listens, and what stops it.
struct Serving {
    at: SocketAddr,
    stop: tokio::sync::oneshot::Sender<()>,
    thread: std::thread::JoinHandle<Result<(), String>>,
}

/// Serves the database kept in `home`, trusting clients of this machine,
/// listing `listed` in SERVER.DATABASES, its log to `log`.
fn serving(home: &Path, listed: &str, log: &Path) -> Serving {
    let line = format!(
        "--dir {} --set SERVER.PORT=0 --set SERVER.TRUST_LOCAL=ON --set SERVER.DATABASES={listed} --log {}",
        home.display(),
        log.display()
    );
    let Command::Serve(config) = parsed(&line) else { panic!("a server") };
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (tell, told) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        turboreld::run(&config, |at| tell.send(at.to_vec()).unwrap(), (async { drop(stopped.await) }, std::future::pending()))
    });
    let at = told.recv().unwrap()[0].parse().unwrap();
    Serving { at, stop, thread }
}

impl Serving {
    /// A connection as X, trusted, of the database `name`, or of the
    /// default for none, committing each statement.
    fn to(&self, name: Option<&str>) -> connection::Result<Connection<TcpStream>> {
        let offer = name.map_or_else(Offer::default, |n| Offer::default().database(n));
        let mut c = Connection::open_offering(TcpStream::connect(self.at).unwrap(), ("X", &mut Trust), offer)?;
        c.set_autocommit(true);
        Ok(c)
    }

    /// Stops it, and waits until it has.
    fn stopped(self) {
        self.stop.send(()).unwrap();
        self.thread.join().unwrap().unwrap();
    }
}

/// The state and whether a message is shown of `name` in
/// INFORMATION_SCHEMA.DATABASES, as the default's owner reads it.
fn shown(owner: &mut Connection<TcpStream>, name: &str) -> Vec<String> {
    let sql = format!("SELECT TRIM(STATE), MESSAGE IS NOT NULL FROM INFORMATION_SCHEMA.DATABASES WHERE NAME = '{name}'");
    rows(&owner.query(&sql).unwrap())
}

/// The label of the job that opens a database again in place once its log
/// failed, if the database `c` is connected to runs it (RULES.md D3820).
fn reopening(c: &mut Connection<TcpStream>) -> Vec<String> {
    rows(&c.query("SELECT TRIM(LABEL) FROM INFORMATION_SCHEMA.JOBS WHERE LABEL = 'turborel-reopen'").unwrap())
}

/// The directories of a test's databases: the default, SALES and HR.
fn directories(scratch: &Scratch) -> [PathBuf; 3] {
    let dirs = [scratch.path("home"), scratch.path("sales"), scratch.path("hr")];
    for dir in &dirs {
        made(dir);
    }
    dirs
}

/// Verifies: [EXTENSION] RULES.md D1551, D1552, D160, D40, D3820. The program
/// opens each database SERVER.DATABASES lists from its directory, beside
/// its own. A table made in SALES is in neither HR nor the default. SALES
/// is closed and opened again by its operator's statements, its rows kept.
/// Its owner backs it up, and the backup restored holds SALES's table
/// alone. The log's lines of SALES's events name it, and the default's
/// tell each database opened. Each, the default too, runs the job that
/// opens it again in place once its log fails (RULES.md D3820).
#[test]
fn the_program_serves_the_databases_it_lists() {
    let scratch = Scratch::new("turboreld-databases");
    let [home, sales, hr] = directories(&scratch);
    let (log, target) = (scratch.path("log"), scratch.path("target"));
    let server = serving(&home, &format!("SALES={},HR={}", sales.display(), hr.display()), &log);
    let mut s = server.to(Some("SALES")).unwrap();
    assert_eq!(done(&s.query("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap()), 0);
    assert_eq!(done(&s.query("INSERT INTO T VALUES (1)").unwrap()), 0);
    assert!(server.to(Some("HR")).unwrap().query("SELECT K FROM X.T").is_err(), "not in HR");
    let mut owner = server.to(None).unwrap();
    assert!(owner.query("SELECT K FROM X.T").is_err(), "not in the default");
    assert_eq!((shown(&mut owner, "SALES"), shown(&mut owner, "HR")), (vec!["OPEN,FALSE".to_owned()], vec!["OPEN,FALSE".to_owned()]));
    let backup = format!("BACKUP DATABASE TO '{}'", target.display());
    assert_eq!(done(&s.query(&backup).unwrap()), 0);
    assert_eq!(done(&owner.query("CLOSE DATABASE SALES").unwrap()), 0);
    assert_eq!(state(&s.query("VALUES 1").unwrap_err()).0, "08006");
    assert_eq!(state(&server.to(Some("SALES")).unwrap_err()).0, "08004");
    assert_eq!(done(&owner.query("OPEN DATABASE SALES").unwrap()), 0);
    assert_eq!(rows(&server.to(Some("SALES")).unwrap().query("SELECT K FROM T").unwrap()), ["1"]);
    for mut c in [server.to(None).unwrap(), server.to(Some("SALES")).unwrap(), server.to(Some("HR")).unwrap()] {
        assert_eq!(reopening(&mut c), ["turborel-reopen"], "opened again in place once its log fails");
    }
    server.stopped();
    let told = std::fs::read_to_string(&log).unwrap();
    assert!(told.contains(r#""event":"database_opened","name":"SALES""#), "{told}");
    assert!(told.contains(r#""event":"database_closed","name":"SALES""#), "{told}");
    assert!(told.lines().any(|l| l.contains(r#""database":"SALES""#) && l.contains(r#""event":"opened""#)), "{told}");
    assert!(told.lines().any(|l| l.contains(r#""database":"HR""#)), "{told}");
    let back = scratch.path("back");
    let Command::Backup(restore, command) = parsed(&format!("--dir {} --restore {}", back.display(), target.display())) else {
        panic!("a backup's command")
    };
    assert!(matches!(command, BackupCommand::Restore { .. }));
    turboreld::run_backup(&restore, &command, &mut Vec::new()).unwrap();
    let restored = serving(&back, "", &scratch.path("log2"));
    assert_eq!(rows(&restored.to(None).unwrap().query("SELECT K FROM X.T").unwrap()), ["1"], "SALES's backup");
    restored.stopped();
}

/// Verifies: [EXTENSION] RULES.md D1551, D57. A database whose recovery
/// fails as the program starts is shown FAILED, with why, and the log says
/// so, while the program serves the others. One whose recovery fails as
/// it is opened again fails so too: OPEN DATABASE is refused with why, and
/// the program serves on.
#[test]
fn a_database_that_cannot_recover_fails_alone() {
    let scratch = Scratch::new("turboreld-databases-damaged");
    let [home, sales, hr] = directories(&scratch);
    damaged(&hr);
    let log = scratch.path("log");
    let server = serving(&home, &format!("SALES={},HR={}", sales.display(), hr.display()), &log);
    let mut owner = server.to(None).unwrap();
    assert_eq!((shown(&mut owner, "HR"), shown(&mut owner, "SALES")), (vec!["FAILED,TRUE".to_owned()], vec!["OPEN,FALSE".to_owned()]));
    assert_eq!(state(&server.to(Some("HR")).unwrap_err()).0, "08004");
    let mut s = server.to(Some("SALES")).unwrap();
    assert_eq!(rows(&s.query("VALUES 1").unwrap()), ["1"]);
    assert_eq!(done(&owner.query("CLOSE DATABASE SALES").unwrap()), 0);
    damaged(&sales);
    let refused = owner.query("OPEN DATABASE SALES").unwrap_err();
    assert!(refused.sqlcode < 0 && !owner.is_lost(), "{refused}");
    assert_eq!(shown(&mut owner, "SALES"), ["FAILED,TRUE"]);
    assert_eq!(rows(&owner.query("VALUES 1").unwrap()), ["1"], "the default serves on");
    server.stopped();
    let told = std::fs::read_to_string(&log).unwrap();
    assert!(told.contains(r#""event":"database_failed","name":"HR""#), "{told}");
    assert!(told.contains(r#""event":"database_failed","name":"SALES""#), "{told}");
}

/// Verifies: [EXTENSION] RULES.md D1551, D3670. A database SERVER.DATABASES
/// lists in a directory not there yet is made by the program as it opens
/// it, and its member file records it kept by no group, as the default's
/// does.
#[test]
fn a_listed_database_made_by_the_program_records_itself_kept_alone() {
    let scratch = Scratch::new("turboreld-databases-made");
    let (home, new) = (scratch.path("home"), scratch.path("new"));
    made(&home);
    let server = serving(&home, &format!("NEW={}", new.display()), &scratch.path("log"));
    let mut owner = server.to(None).unwrap();
    assert_eq!(shown(&mut owner, "NEW"), ["OPEN,FALSE"]);
    server.stopped();
    for dir in [&home, &new] {
        assert_eq!(std::fs::read_to_string(dir.join(turborel::db::MEMBER_FILE)).unwrap(), "standalone\n", "{}", dir.display());
    }
}
