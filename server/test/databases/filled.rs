//! A database served beside the default whose disk fills, so a commit
//! fails and its changes stop, and is freed (RULES.md D1552, D3820,
//! D3823). The default's owner closes it and opens it again at once, and
//! it takes changes, its committed rows kept. Opened as the program opens
//! it, it opens itself again once the disk has room, with no statement of
//! the owner's. Closed while the disk is full, or failing to open on it, it
//! gives its directory's lock up at once.

use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use turborel::db::{Database, OpenOptions};
use turborel::disk::io::FileSystem;
use turborel::error::Result;
use turborel::value::Value;
use turborel_server::auth::Trust as Trusted;
use turborel_server::databases::{DATABASES, Opened, Opener};
use turborel_test_support::full::FullDisk;
use turborel_test_support::server::{Running, start_opening};

use super::{own, to};
use crate::common::{Kept, done, rows, state};

/// Where SALES is kept on the disk.
const SALES: &str = "/sales";

/// Opens each database from its directory on one disk that fills, its
/// owner OWNER and its clients trusted, and closes it as a program does.
struct OnDisk(Arc<FullDisk>);

impl Opener for OnDisk {
    fn open(&self, _: &str, directory: &str) -> Result<Opened> {
        let db = Database::new();
        let fs: Arc<dyn FileSystem> = self.0.clone();
        db.open_files(&fs, Path::new(directory), &OpenOptions::default())?;
        if db.owner()?.is_none() {
            db.create_user("OWNER", b"x")?;
            db.set_owner("OWNER")?;
        }
        Ok(Opened { database: db, authenticators: vec![Arc::new(Trusted)] })
    }

    fn close(&self, _: &str, db: &Database) -> Result<()> {
        db.close()
    }
}

/// Opens and closes each database as the program does (`turboreld`'s
/// `served.rs`): asked to open itself again once its log fails, and closed
/// as a crash leaves it if it cannot be closed cleanly, so its lock is
/// always given up. One that fails to open is closed so too.
struct AsProgram(OnDisk);

impl Opener for AsProgram {
    fn open(&self, name: &str, directory: &str) -> Result<Opened> {
        let opened = self.0.open(name, directory)?;
        opened.database.reopen_when_stopped().or_else(|refused| opened.database.close_without_checkpoint().and(Err(refused)))?;
        Ok(opened)
    }

    fn close(&self, _: &str, db: &Database) -> Result<()> {
        db.close().or_else(|refused| db.close_without_checkpoint().and(Err(refused)))
    }
}

/// The longest a test waits for SALES to open itself again, its job
/// trying a second apart at first.
const PATIENCE: Duration = Duration::from_secs(60);

/// A server whose default lists SALES, made on `disk` holding X.T and
/// closed, opened by `opener`.
fn serving(disk: &Arc<FullDisk>, opener: Arc<dyn Opener>) -> (Database, Running) {
    let made = OnDisk(Arc::clone(disk)).open("", SALES).unwrap().database;
    made.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap();
    made.close().unwrap();
    drop(made);
    let db = own(&Kept::default());
    turborel_server::databases::declare(&db).unwrap();
    db.set_setting(DATABASES, &Value::Char(format!("SALES={SALES}").into())).unwrap();
    let server = start_opening(&db, opener);
    (db, server)
}

/// Fills `disk` under SALES of `server`, after a row committed, so the
/// commit of the next fails and SALES takes no change (SQLCODE -915).
fn filled(server: &Running, disk: &FullDisk) {
    let mut s = to(server, Some("SALES"), "X").unwrap();
    assert_eq!(done(&s.query("INSERT INTO T VALUES (1)").unwrap()), 0);
    disk.fill(true);
    let failed = s.query("INSERT INTO T VALUES (2)").unwrap_err();
    assert!(state(&failed).1 < 0, "the commit fails on a full disk: {failed}");
    let mut t = to(server, Some("SALES"), "X").unwrap();
    assert_eq!(state(&t.query("INSERT INTO T VALUES (3)").unwrap_err()).1, -915, "its changes stopped");
}

/// Verifies: [EXTENSION] RULES.md D1552, D3823. A database served beside the
/// default, whose disk filled until a commit failed, and was freed, is
/// closed by the default's owner's CLOSE DATABASE and opened again at once
/// by OPEN DATABASE, its directory's lock given up as it closed. It takes
/// changes, the row committed before kept. Regression test (R-TEST-7).
/// Before, the close failed (SQLCODE -915) and left it FAILED, and the
/// open was refused by its own lock until whatever held it let it go.
#[test]
fn a_database_whose_disk_filled_closes_and_opens_again_at_once() {
    let disk = Arc::new(FullDisk::new());
    let (_home, server) = serving(&disk, Arc::new(OnDisk(Arc::clone(&disk))));
    filled(&server, &disk);
    disk.fill(false);
    let mut owner = to(&server, None, "OWNER").unwrap();
    assert_eq!(done(&owner.query("CLOSE DATABASE SALES").unwrap()), 0, "closed");
    assert_eq!(done(&owner.query("OPEN DATABASE SALES").unwrap()), 0, "opened again at once");
    let mut s = to(&server, Some("SALES"), "X").unwrap();
    assert_eq!(done(&s.query("INSERT INTO T VALUES (4)").unwrap()), 0, "it takes changes");
    assert_eq!(rows(&s.query("SELECT K FROM T ORDER BY K").unwrap()), ["1", "4"]);
}

/// Verifies: [EXTENSION] RULES.md D3820. A database served beside the
/// default, opened as the program opens it, whose disk filled until a
/// commit failed, opens itself again in place once the disk is freed, and
/// takes changes with no statement of the default's owner, shown OPEN
/// throughout. So again a second time. Regression test (R-TEST-7). Before,
/// it took no change until its owner closed and opened it.
#[test]
fn a_served_database_opens_itself_again_once_its_disk_is_freed() {
    let disk = Arc::new(FullDisk::new());
    let (_home, server) = serving(&disk, Arc::new(AsProgram(OnDisk(Arc::clone(&disk)))));
    let mut owner = to(&server, None, "OWNER").unwrap();
    for k in [10_u32, 20] {
        filled(&server, &disk);
        disk.fill(false);
        let began = Instant::now();
        let taken = loop {
            // A login while it opens again is refused (SQLSTATE 08T02).
            if let Ok(mut s) = to(&server, Some("SALES"), "X")
                && s.query(&format!("INSERT INTO T VALUES ({k})")).is_ok()
            {
                break true;
            }
            if began.elapsed() > PATIENCE {
                break false;
            }
            thread::sleep(Duration::from_millis(100));
        };
        assert!(taken, "{k} taken once the disk has room");
        let shown = rows(&owner.query("SELECT TRIM(STATE) FROM INFORMATION_SCHEMA.DATABASES WHERE NAME = 'SALES'").unwrap());
        assert_eq!(shown, ["OPEN"]);
    }
    let mut s = to(&server, Some("SALES"), "X").unwrap();
    assert_eq!(rows(&s.query("SELECT K FROM T WHERE K IN (10, 20) ORDER BY K").unwrap()), ["10", "20"]);
}

/// Verifies: [EXTENSION] RULES.md D3823, D1552. A database served beside the
/// default, opened as the program opens it, whose disk filled until a
/// commit failed, is closed by CLOSE DATABASE while the disk is still full,
/// as a crash leaves it. OPEN DATABASE then fails on the full disk, and the
/// database is shown FAILED. Each gives its directory's lock up at once, so
/// once the disk is freed OPEN DATABASE opens it, recovered, its committed
/// rows kept. Regression test (R-TEST-7).
#[test]
fn a_database_closed_or_failed_on_a_full_disk_gives_its_lock_up_at_once() {
    let disk = Arc::new(FullDisk::new());
    let (_home, server) = serving(&disk, Arc::new(AsProgram(OnDisk(Arc::clone(&disk)))));
    filled(&server, &disk);
    let mut owner = to(&server, None, "OWNER").unwrap();
    assert_eq!(done(&owner.query("CLOSE DATABASE SALES").unwrap()), 0, "closed though the disk is full");
    let refused = owner.query("OPEN DATABASE SALES").unwrap_err();
    assert!(state(&refused).1 < 0 && !refused.message.contains("is locked"), "not opened on a full disk: {refused}");
    let shown = rows(&owner.query("SELECT TRIM(STATE) FROM INFORMATION_SCHEMA.DATABASES WHERE NAME = 'SALES'").unwrap());
    assert_eq!(shown, ["FAILED"]);
    disk.fill(false);
    assert_eq!(done(&owner.query("OPEN DATABASE SALES").unwrap()), 0, "opened once there is room, no lock held");
    let mut s = to(&server, Some("SALES"), "X").unwrap();
    assert_eq!(rows(&s.query("SELECT K FROM T ORDER BY K").unwrap()), ["1"]);
    assert_eq!(done(&s.query("INSERT INTO T VALUES (5)").unwrap()), 0);
}
