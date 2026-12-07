//! Logins to a member made anew in a directory marked made again, which
//! holds none of its group's state until its replica installs it (RULES.md
//! D4200). Meanwhile each is refused as a connection to make again
//! (SQLSTATE 08T02), never as a wrong password, and once the state is in,
//! or the group's log from its first record, each is taken. A member made
//! new in an empty directory, and one opened again in place, take logins
//! as before. A member made anew that starts again before its state
//! arrives finds itself made anew still, by the mark its directory keeps
//! while it holds no record (RULES.md D4201).

use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, Standby};
use turborel::disk::io::{FileSystem, OpenMode};
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result, SqlState};
use turborel::files::REMADE;
use turborel::log::{Log, Lsn, MemoryLog};
use turborel_test_support::database::rows;

use super::Fetcher;
use crate::transfer::filled;

/// A replica whose database is made anew at `/db`, its directory marked
/// made again as an install that failed part way leaves it, its journal
/// holding every record.
fn made_anew() -> Fetcher {
    let node: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    node.create_dir_all(Path::new("/db")).unwrap();
    node.open(&Path::new("/db").join(REMADE), OpenMode::CreateNew).unwrap();
    let f = Fetcher::over(Lsn(0), node);
    assert!(f.fs.exists(&Path::new("/db").join(REMADE)).unwrap(), "made anew, the mark kept");
    f
}

/// Whether a login to `db` is refused as one to make again while its
/// member awaits its group's state.
fn refused_awaiting(db: &Database) -> bool {
    let Err(refused) = db.login_service() else { return false };
    assert_eq!((refused.code, refused.sqlstate()), (Code::Connection, SqlState::REOPENING), "{refused}");
    refused.msg.contains("awaits its group's state")
}

/// Verifies: [DESIGN] RULES.md D4200, D3620, D2918. A member made anew in
/// a directory marked made again refuses a login as a connection to make
/// again (SQLCODE -919, SQLSTATE 08T02), saying it awaits its group's
/// state, while its state transfer is held back, fetched and not yet
/// installed. Installed, the login is taken and every row is read, and
/// the member opened again in place after takes it too. Regression test
/// (R-TEST-7): the login was taken on its empty database, so a server
/// refused a valid user as a wrong password (28000).
#[test]
fn a_member_made_anew_refuses_logins_until_its_state_is_installed() {
    let f = made_anew();
    assert!(refused_awaiting(&f.db), "refused as it opens");
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let source = filled(&fs, "/source", 300_i32);
    f.fetch(&mut *source.export().unwrap());
    assert!(refused_awaiting(&f.db), "refused while the install is owed");
    f.driver.carry_out(&f.db).unwrap();
    assert!(f.driver.failed().is_none(), "{:?}", f.driver.failed());
    assert_eq!(f.asked.installed.lock().unwrap().len(), 1_usize, "installed");
    assert!(f.db.login_service().is_ok(), "taken once installed");
    assert_eq!(rows(&f.db.session("APP"), "SELECT COUNT(*) FROM T"), Ok(vec!["300".to_owned()]));
    Standby::depose(&f.db).unwrap();
    Standby::reopen(&f.db).unwrap();
    assert!(f.db.login_service().is_ok(), "taken once opened again in place");
}

/// Verifies: [DESIGN] RULES.md D4200, D3806, R-TEST-8. A member made anew
/// in a directory marked made again (true) holding no record (true)
/// refuses a login. Given its group's log from its first record instead
/// of a state, it holds a record (false), its directory's mark taken out
/// (RULES.md D4201), and takes the login. A member
/// made new in an empty directory (false), holding no record either
/// (true), takes it, as before.
#[test]
fn a_member_made_anew_takes_logins_once_it_holds_its_groups_log() {
    let f = made_anew();
    assert!(refused_awaiting(&f.db), "made anew, holding no record");
    let group = Arc::new(MemoryLog::new());
    let writer = Database::new();
    let logged: Arc<dyn Log> = group.clone();
    writer.set_log(logged).unwrap();
    writer.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    let s = writer.session("APP");
    s.run("INSERT INTO T VALUES (1)").unwrap();
    s.commit().unwrap();
    drop(s);
    let records: Vec<Result<(Lsn, Vec<u8>)>> = group.read_from(Lsn(0)).collect();
    assert!(Standby::replay(&f.db, &mut records.into_iter()).unwrap() > Lsn(0));
    assert!(f.db.login_service().is_ok(), "made anew, holding the group's log");
    assert!(!f.fs.exists(&Path::new("/db").join(REMADE)).unwrap(), "the mark taken out once it holds a record");
    assert_eq!(rows(&f.db.session("APP"), "SELECT K FROM T"), Ok(vec!["1".to_owned()]));
    let fresh = Fetcher::new(Lsn(0));
    assert_eq!(fresh.driver.holds(), Lsn(0));
    assert!(fresh.db.login_service().is_ok(), "made new, not anew");
}

/// Verifies: [DESIGN] RULES.md D4201, D4200, R-TEST-7. A member made anew
/// that is closed and started again, as a node killed and started again,
/// before its state transfer arrives finds its directory still marked
/// made again beside the catalog made anew, and refuses a login as one to
/// make again (SQLSTATE 08T02). Its state installed, the mark goes and
/// the login is taken. Regression test: the mark went as the catalog was
/// made, so the member started again took logins on its empty database,
/// refusing valid users as wrong passwords.
#[test]
fn a_member_made_anew_started_again_refuses_logins_until_its_state_is_installed() {
    let before = made_anew();
    let node = Arc::clone(&before.fs);
    before.db.close().unwrap();
    drop(before);
    let f = Fetcher::over(Lsn(0), node);
    assert!(f.fs.exists(&Path::new("/db").join(REMADE)).unwrap(), "the mark kept across the start");
    assert!(refused_awaiting(&f.db), "refused as it starts again");
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let source = filled(&fs, "/source", 300_i32);
    f.fetch(&mut *source.export().unwrap());
    f.driver.carry_out(&f.db).unwrap();
    assert!(f.driver.failed().is_none(), "{:?}", f.driver.failed());
    assert!(f.db.login_service().is_ok(), "taken once installed");
    assert!(!f.fs.exists(&Path::new("/db").join(REMADE)).unwrap(), "the mark taken out");
    assert_eq!(rows(&f.db.session("APP"), "SELECT COUNT(*) FROM T"), Ok(vec!["300".to_owned()]));
}
