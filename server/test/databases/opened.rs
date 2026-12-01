//! Databases a server opens by the directories SERVER.DATABASES lists, and
//! closes, the others served throughout (RULES.md D1551, D1552). One whose
//! recovery fails, as the server starts or as it is opened again, fails
//! alone.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use turborel::db::{Database, OpenOptions};
use turborel::error::Result;
use turborel::value::Value;
use turborel_server::auth::Trust as Trusted;
use turborel_server::databases::{DATABASES, Opened, Opener};
use turborel_test_support::Scratch;
use turborel_test_support::server::start_opening;

use super::{COMES, hello, own, serve, to};
use crate::common::{Kept, done, rows, state};

/// Opens each database from its directory, as a program does, its owner
/// OWNER and its clients trusted. It refuses to close one that still shows
/// a connection, as the server must end them all first.
struct Dirs;

impl Opener for Dirs {
    fn open(&self, _: &str, directory: &str) -> Result<Opened> {
        let db = Database::new();
        db.open_files(&db.file_system()?, Path::new(directory), &OpenOptions::default())?;
        if db.owner()?.is_none() {
            db.create_user("OWNER", b"x")?;
            db.set_owner("OWNER")?;
        }
        Ok(Opened { database: db, authenticators: vec![Arc::new(Trusted)] })
    }

    fn close(&self, name: &str, db: &Database) -> Result<()> {
        let session = db.session("OWNER");
        let mut cursor = session.open_cursor("SELECT COUNT(*) FROM INFORMATION_SCHEMA.CONNECTIONS")?;
        let shown = cursor.fetch()?.map(|row| row[0].to_string()).unwrap_or_default();
        drop(cursor);
        session.rollback()?;
        drop(session);
        if shown != "0" {
            let msg = format!("[EXTENSION] {name} is closed with {shown} connections shown");
            return Err(turborel::error::SqlError::new(turborel::error::Code::Api, msg));
        }
        db.close()
    }
}

/// A database made in `dir` and closed, holding X.T.
fn made(dir: &Path) {
    let db = Dirs.open("", &dir.display().to_string()).unwrap().database;
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap();
    db.close().unwrap();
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

/// The state INFORMATION_SCHEMA.DATABASES shows of `name`, read by the
/// default's owner over `owner`, and whether a message is shown.
fn shown(owner: &mut turborel_client::connection::Connection<std::net::TcpStream>, name: &str) -> Vec<String> {
    let sql = format!("SELECT TRIM(STATE), MESSAGE IS NOT NULL FROM INFORMATION_SCHEMA.DATABASES WHERE NAME = '{name}'");
    rows(&owner.query(&sql).unwrap())
}

/// Waits until `owner` is shown `name` in `state`, as a change of
/// SERVER.DATABASES is followed on a task of its own.
fn until(owner: &mut turborel_client::connection::Connection<std::net::TcpStream>, name: &str, state: &[&str]) {
    let since = Instant::now();
    while shown(owner, name) != state {
        assert!(since.elapsed() < COMES, "{name}: {:?}", shown(owner, name));
        thread::sleep(Duration::from_millis(20));
    }
}

/// The default of a server opening databases by directory, owned by OWNER,
/// listing `listed` before it starts, its events kept by the second.
fn listing(listed: &str) -> (Database, Kept, turborel_test_support::server::Running) {
    let kept = Kept::default();
    let db = own(&kept);
    turborel_server::databases::declare(&db).unwrap();
    db.set_setting(DATABASES, &Value::Char(listed.into())).unwrap();
    let server = start_opening(&db, Arc::new(Dirs));
    (db, kept, server)
}

/// Verifies: [EXTENSION] RULES.md D1551, D1552. A database SERVER.DATABASES
/// lists is open as the server takes connections, and its committed rows
/// are kept through CLOSE DATABASE and OPEN DATABASE. Closing it ends its
/// connections (SQLSTATE 08006) and refuses a Hello naming it (08004);
/// OPEN of one open and CLOSE of one closed change nothing. A change of
/// the setting opens a database it adds and closes, and forgets, one it
/// takes out. The default's sink is told each.
#[test]
fn listed_databases_open_and_close_on_their_own() {
    let scratch = Scratch::new("databases-listed");
    let (sales, hr) = (scratch.path("sales"), scratch.path("hr"));
    made(&sales);
    made(&hr);
    let (home_db, kept, server) = listing(&format!("SALES={}", sales.display()));
    let mut owner = to(&server, None, "OWNER").unwrap();
    assert_eq!(shown(&mut owner, "SALES"), ["OPEN,FALSE"]);
    let mut s = to(&server, Some("SALES"), "X").unwrap();
    assert_eq!(done(&s.query("INSERT INTO T VALUES (1)").unwrap()), 0);
    assert_eq!(done(&owner.query("OPEN DATABASE SALES").unwrap()), 0, "open already");
    assert_eq!(done(&owner.query("CLOSE DATABASE SALES").unwrap()), 0);
    assert_eq!(state(&s.query("VALUES 1").unwrap_err()).0, "08006", "ended");
    assert_eq!(shown(&mut owner, "SALES"), ["CLOSED,FALSE"]);
    let mut raw = server.raw();
    raw.send(&hello("SALES"));
    assert_eq!(state(&raw.refusal()).0, "08004");
    assert_eq!(done(&owner.query("CLOSE DATABASE SALES").unwrap()), 0, "closed already");
    assert_eq!(done(&owner.query("OPEN DATABASE sales").unwrap()), 0);
    let mut s = to(&server, Some("SALES"), "X").unwrap();
    assert_eq!(rows(&s.query("SELECT K FROM T").unwrap()), ["1"], "kept");
    let both = format!("SET DATABASE {DATABASES} = 'SALES={}, HR={}'", sales.display(), hr.display());
    assert_eq!(done(&owner.query(&both).unwrap()), 0);
    until(&mut owner, "HR", &["OPEN,FALSE"]);
    assert_eq!(rows(&s.query("SELECT K FROM T").unwrap()), ["1"], "SALES served throughout");
    let only_hr = format!("SET DATABASE {DATABASES} = 'HR={}'", hr.display());
    assert_eq!(done(&owner.query(&only_hr).unwrap()), 0);
    until(&mut owner, "SALES", &[]);
    assert_eq!(state(&s.query("VALUES 1").unwrap_err()).0, "08006", "taken out, ended");
    let changes = kept.of("Database");
    let named = |name: &str, change: &str| changes.iter().filter(|e| e.contains(name) && e.contains(change)).count();
    assert_eq!((named("SALES", "Opened"), named("SALES", "Closed"), named("HR", "Opened")), (2, 2, 1), "{changes:?}");
    drop(home_db);
}

/// Verifies: [EXTENSION] RULES.md D1552, D1551. Only the default's owner
/// opens and closes a database (SQLCODE -104). A name SERVER.DATABASES
/// does not list is refused (SQLSTATE 08003), and so is either statement
/// in a database served beside the default, which names no other. A
/// database a program served is closed by CLOSE DATABASE and forgotten.
#[test]
fn only_the_default_owner_opens_and_closes() {
    let (_db, _, server) = listing("");
    let hr = own(&Kept::default());
    serve(&server, "HR", &hr);
    let mut x = to(&server, None, "X").unwrap();
    assert_eq!(state(&x.query("CLOSE DATABASE HR").unwrap_err()).1, -104);
    let mut owner = to(&server, None, "OWNER").unwrap();
    assert_eq!(state(&owner.query("OPEN DATABASE NOPE").unwrap_err()).0, "08003");
    assert_eq!(done(&owner.query("OPEN DATABASE HR").unwrap()), 0, "open already");
    let mut hr_owner = to(&server, Some("HR"), "OWNER").unwrap();
    assert_eq!(state(&hr_owner.query("CLOSE DATABASE HR").unwrap_err()).0, "08003", "of no server's default");
    assert_eq!(done(&owner.query("CLOSE DATABASE HR").unwrap()), 0);
    assert_eq!(state(&hr_owner.query("VALUES 1").unwrap_err()).0, "08006");
    assert_eq!(shown(&mut owner, "HR"), Vec::<String>::new(), "forgotten");
    assert_eq!(state(&owner.query("CLOSE DATABASE HR").unwrap_err()).0, "08003");
    assert_eq!(state(&owner.query("OPEN DATABASE HR").unwrap_err()).0, "08003", "given, so of no directory to open by");
}

/// Verifies: [EXTENSION] RULES.md D1551, D57. A listed database whose
/// recovery fails as the server starts is FAILED, its message shown, and
/// told to the default's sink, while the others are served. One whose
/// recovery fails as it is opened again fails so too, OPEN DATABASE
/// refused with its failure, and the default serves on.
#[test]
fn a_database_that_cannot_recover_fails_alone() {
    let scratch = Scratch::new("databases-damaged");
    let (good, bad) = (scratch.path("good"), scratch.path("bad"));
    made(&good);
    made(&bad);
    damaged(&bad);
    let (_db, kept, server) = listing(&format!("GOOD={},BAD={}", good.display(), bad.display()));
    let mut owner = to(&server, None, "OWNER").unwrap();
    assert_eq!((shown(&mut owner, "BAD"), shown(&mut owner, "GOOD")), (vec!["FAILED,TRUE".to_owned()], vec!["OPEN,FALSE".to_owned()]));
    assert_eq!(kept.of("Database").iter().filter(|e| e.contains("BAD") && e.contains("Failed")).count(), 1, "{:?}", kept.all());
    let mut raw = server.raw();
    raw.send(&hello("BAD"));
    assert_eq!(state(&raw.refusal()).0, "08004");
    let mut g = to(&server, Some("GOOD"), "X").unwrap();
    assert_eq!(done(&g.query("INSERT INTO T VALUES (2)").unwrap()), 0);
    assert_eq!(done(&owner.query("CLOSE DATABASE GOOD").unwrap()), 0);
    damaged(&good);
    let refused = owner.query("OPEN DATABASE GOOD").unwrap_err();
    assert!(refused.sqlcode < 0 && !owner.is_lost(), "{refused}");
    assert_eq!(shown(&mut owner, "GOOD"), ["FAILED,TRUE"]);
    assert_eq!(rows(&owner.query("VALUES 1").unwrap()), ["1"], "the default serves on");
}

/// Times SALES is closed and opened again under load.
const ROUNDS: u64 = 8;

/// Verifies: [EXTENSION] RULES.md D1551, D1552. Under load, a database
/// closed and opened again, round after round, ends its own connections
/// alone. Clients of the default and of HR, running statements all along,
/// see none fail. Each row committed in SALES is kept.
#[test]
fn opening_and_closing_under_load_leaves_the_others_running() {
    let scratch = Scratch::new("databases-load");
    let sales = scratch.path("sales");
    made(&sales);
    let (_db, _, server) = listing(&format!("SALES={}", sales.display()));
    let hr = own(&Kept::default());
    serve(&server, "HR", &hr);
    let stop = Arc::new(AtomicBool::new(false));
    let ran = Arc::new(AtomicU64::new(0));
    let loads: Vec<_> = [Some("HR"), None]
        .into_iter()
        .map(|name| {
            let mut c = to(&server, name, "X").unwrap();
            let (stop, ran) = (Arc::clone(&stop), Arc::clone(&ran));
            thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    assert_eq!(rows(&c.query("VALUES 1").unwrap()), ["1"], "{name:?}");
                    ran.fetch_add(1, Ordering::Relaxed);
                }
            })
        })
        .collect();
    let mut owner = to(&server, None, "OWNER").unwrap();
    for round in 0..ROUNDS {
        let mut s = to(&server, Some("SALES"), "X").unwrap();
        assert_eq!(done(&s.query(&format!("INSERT INTO T VALUES ({round})")).unwrap()), 0);
        let mut idle = to(&server, Some("SALES"), "X").unwrap();
        assert_eq!(done(&owner.query("CLOSE DATABASE SALES").unwrap()), 0);
        assert_eq!(state(&idle.query("VALUES 1").unwrap_err()).0, "08006", "round {round}");
        assert_eq!(done(&owner.query("OPEN DATABASE SALES").unwrap()), 0);
    }
    let before = ran.load(Ordering::Relaxed);
    let since = Instant::now();
    while ran.load(Ordering::Relaxed) < before + 10 {
        assert!(since.elapsed() < COMES, "the loads run");
        thread::yield_now();
    }
    stop.store(true, Ordering::Relaxed);
    for load in loads {
        load.join().unwrap();
    }
    let mut s = to(&server, Some("SALES"), "X").unwrap();
    assert_eq!(rows(&s.query("SELECT COUNT(*) FROM T").unwrap()), [ROUNDS.to_string()]);
}
