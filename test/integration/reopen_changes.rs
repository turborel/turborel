//! A change a statement makes outside a transaction while its database is
//! opened again in place (RULES.md D57, D1413). The statement is admitted
//! by a primary, which is deposed and opened again before the change is
//! made. Meanwhile the database's state is the one it was before it was
//! first opened from its files, with no log, until its files are opened
//! again into it. The change is refused as a connection lost, and the
//! database opened again holds what its group committed and nothing of it.
//! A test hook holds the statement before its change, and the log storage
//! holds the reopen as it opens the log, so the change is tried at that
//! point and no other.

use std::path::Path;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use turborel::db::{Credentials, Database, LogStorage, OpenOptions, OpenedLog, Standby, StorePlace};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::value::{Decimal, Value};

/// The directory of the following database.
const DIR: &str = "/db";

/// How long a test waits for a thread it holds before taking it as hung.
const HANG: Duration = Duration::from_secs(120);

/// What a log storage runs as it next opens its log.
type Pause = Box<dyn FnOnce() + Send>;

/// A log storage giving one log, as a replica's driver gives its own, which
/// runs the pause it was given, once, as it next opens it.
struct Pausing {
    log: Arc<MemoryLog>,
    pause: Arc<Mutex<Option<Pause>>>,
}

impl LogStorage for Pausing {
    fn name(&self) -> &'static str {
        "pausing"
    }
    fn open(&self, _place: &StorePlace<'_>) -> Result<Option<OpenedLog>> {
        let pause = self.pause.lock().unwrap().take();
        if let Some(pause) = pause {
            pause();
        }
        Ok(Some(OpenedLog { log: Arc::clone(&self.log) as Arc<dyn Log>, cut: 0_u64 }))
    }
    fn exists(&self, _place: &StorePlace<'_>) -> Result<bool> {
        Ok(false)
    }
    fn create(&self, _place: &StorePlace<'_>) -> Result<Arc<dyn Log>> {
        Ok(Arc::clone(&self.log) as Arc<dyn Log>)
    }
}

/// A credentials plug-in whose verifier is the password as given. A
/// test-local plug-in (RULES.md D6).
struct Plain;

impl Credentials for Plain {
    fn name(&self) -> &'static str {
        "plain"
    }
    fn verifier(&self, _user: &str, password: &str) -> Result<Vec<u8>> {
        Ok(password.as_bytes().to_vec())
    }
}

/// The log's last position.
fn last(log: &MemoryLog) -> Lsn {
    Lsn(log.end().0 - 1_u64)
}

/// The records of `log` after `holds`, through its end, given to `db`.
fn give(db: &Database, log: &MemoryLog, holds: Lsn) {
    let through = last(log);
    let records: Vec<_> = log.read_from(Lsn(holds.0 + 1_u64)).take_while(|r| r.as_ref().is_ok_and(|(at, _)| *at <= through)).collect();
    Standby::replay(db, &mut records.into_iter()).unwrap();
}

/// A primary logging to `log`, owned by ANN, with schema APP and its table
/// T holding one row; and a replica's database, opened from its files to
/// follow `log` through a `Pausing` storage, checkpointed, and promoted to
/// serve over it. The storage's pause is the third.
fn promoted(log: &Arc<MemoryLog>) -> (Database, Database, Arc<Mutex<Option<Pause>>>) {
    let primary = Database::new();
    primary.set_log(Arc::clone(log) as Arc<dyn Log>).unwrap();
    primary.create_user("ANN", b"ann").unwrap();
    primary.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL, V CHAR(10))").unwrap();
    let app = primary.session("APP");
    app.run("INSERT INTO T VALUES (1, 'one')").unwrap();
    app.commit().unwrap();
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let pause = Arc::new(Mutex::new(None));
    let replica = Database::new();
    replica.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into())).unwrap();
    replica.set_credentials(Box::new(Plain)).unwrap();
    replica.set_log_storage(Box::new(Pausing { log: Arc::clone(log), pause: Arc::clone(&pause) })).unwrap();
    let holds = replica.open_following(&fs, Path::new(DIR), &OpenOptions::default()).unwrap();
    give(&replica, log, holds);
    replica.checkpoint().unwrap();
    replica.promote(Arc::clone(log) as Arc<dyn Log>).unwrap();
    (primary, replica, pause)
}

/// Runs `sql` in a session of `auth` of `db`, held before the first change
/// it makes outside a transaction. Meanwhile `db` is deposed and opened
/// again in place, and the change is tried while the reopen is held as it
/// opens the log, its state then the one before the files were opened.
/// The reopen then ends. The statement's outcome, and through where the
/// database then holds the log.
fn changed_while_reopened(db: &Database, pause: &Mutex<Option<Pause>>, (auth, sql): (&str, &str)) -> (Result<()>, Lsn) {
    std::thread::scope(|scope| {
        let (held, statement_held) = channel();
        let (go, statement_goes) = channel::<()>();
        let statement = scope.spawn(move || {
            let session = db.session(auth);
            Database::pause_next_change(Box::new(move || {
                held.send(()).unwrap();
                statement_goes.recv().unwrap();
            }));
            session.run(sql).map(drop)
        });
        statement_held.recv_timeout(HANG).unwrap();
        db.depose().unwrap();
        let (opening, reopen_held) = channel();
        let (resume, reopen_resumes) = channel::<()>();
        *pause.lock().unwrap() = Some(Box::new(move || {
            opening.send(()).unwrap();
            reopen_resumes.recv().unwrap();
        }));
        let reopen = scope.spawn(|| db.reopen());
        reopen_held.recv_timeout(HANG).unwrap();
        go.send(()).unwrap();
        let outcome = statement.join().unwrap();
        resume.send(()).unwrap();
        (outcome, reopen.join().unwrap().unwrap())
    })
}

/// The SQLCODE's class and the SQLSTATE `outcome` failed with, if it failed.
fn lost(outcome: &Result<()>) -> Option<(Code, SqlState)> {
    outcome.as_ref().err().map(|e: &SqlError| (e.code, e.sqlstate()))
}

/// Verifies: [DESIGN] RULES.md D57, D1413. A CREATE USER a primary admitted
/// is held before its change while the primary is deposed and opened again
/// in place. Tried while the reopen opens the log, the change is refused as
/// a connection lost (SQLCODE -919, SQLSTATE 08006). Opened again and given
/// the log, the database holds the users and the owner its group
/// committed, and not the user. Regression test (R-TEST-7). The change was
/// made on the state the reopen began from, which has no log and no users,
/// so the user was logged nowhere, made the database's owner, and served by
/// that node alone.
#[test]
fn a_user_created_while_its_database_is_opened_again_is_refused() {
    let log = Arc::new(MemoryLog::new());
    let (primary, replica, pause) = promoted(&log);
    let (outcome, holds) = changed_while_reopened(&replica, &pause, ("ANN", "CREATE USER BOB PASSWORD 'bob'"));
    assert_eq!(lost(&outcome), Some((Code::Connection, SqlState::CONNECTION_FAILURE)), "{outcome:?}");
    give(&replica, &log, holds);
    assert_eq!(replica.users().unwrap(), primary.users().unwrap(), "the users its group committed");
    assert_eq!(replica.owner().unwrap().as_deref(), Some("ANN"));
}

/// Verifies: [DESIGN] RULES.md D57, D1413. As for a user, a SET DATABASE and
/// a CREATE INDEX a primary admitted, held before their changes while it is
/// deposed and opened again in place, are refused as connections lost
/// (SQLSTATE 08006). Opened again and given the log, the database holds the
/// setting its group committed. Regression test (R-TEST-7). The setting was
/// made on the state the reopen began from, logged nowhere, and the index
/// was looked for there.
#[test]
fn a_definition_made_while_its_database_is_opened_again_is_refused() {
    for (auth, sql) in [("ANN", "SET DATABASE DIAGNOSTICS.LEVEL = 'WARNING'"), ("APP", "CREATE INDEX T_K ON T (K)")] {
        let log = Arc::new(MemoryLog::new());
        let (primary, replica, pause) = promoted(&log);
        let (outcome, holds) = changed_while_reopened(&replica, &pause, (auth, sql));
        assert_eq!(lost(&outcome), Some((Code::Connection, SqlState::CONNECTION_FAILURE)), "{sql}: {outcome:?}");
        give(&replica, &log, holds);
        let level = |db: &Database| db.setting("DIAGNOSTICS.LEVEL").unwrap().to_string();
        assert_eq!(level(&replica), level(&primary), "{sql}: the setting its group committed");
    }
}

/// STORAGE.MAX_BYTES of `db`, as its setting and as its room has it, and
/// DATABASE.HOLD_MESSAGE, both node's values.
fn limit(db: &Database) -> (String, u64, String) {
    let message = db.setting("DATABASE.HOLD_MESSAGE").unwrap().to_literal();
    (db.setting("STORAGE.MAX_BYTES").unwrap().to_literal(), Standby::space(db).unwrap().max, message)
}

/// Sets STORAGE.MAX_BYTES of `db` to `bytes` and DATABASE.HOLD_MESSAGE to
/// a text naming them.
fn set(db: &Database, bytes: i128) {
    db.set_setting("STORAGE.MAX_BYTES", &Value::Exact(Decimal::new(bytes, 0))).unwrap();
    db.set_setting("DATABASE.HOLD_MESSAGE", &Value::Char(format!("held {bytes}").into())).unwrap();
}

/// What `limit` gives once `set` set `bytes`.
fn held(bytes: i128) -> (String, u64, String) {
    (bytes.to_string(), u64::try_from(bytes).unwrap(), format!("'held {bytes}'"))
}

/// Verifies: [DESIGN] RULES.md D4316, D3321, D3640. A replica's database
/// is deposed and opened again in place four times, two node's values,
/// STORAGE.MAX_BYTES and DATABASE.HOLD_MESSAGE, set before the first, while
/// the next ends its service and before it begins the next, while the next
/// opens its log, the new service begun, and after the last. Each time it
/// holds the values last set, the limit as its setting and as its room, so
/// its opening's writes are judged by the limit as it stands. Regression
/// test (R-TEST-7): the service ending took the node's values before it
/// held the turn, so values set meanwhile were lost, and a replica whose
/// opening again its limit refused kept refusing once the limit was raised.
#[test]
fn node_values_set_while_a_database_is_opened_again_hold() {
    let log = Arc::new(MemoryLog::new());
    let (_primary, replica, pause) = promoted(&log);
    set(&replica, 1_000_000_000);
    replica.depose().unwrap();
    replica.reopen().unwrap();
    assert_eq!(limit(&replica), held(1_000_000_000), "set before");
    let ending = replica.clone();
    Database::pause_next_service(Box::new(move || set(&ending, 2_000_000_000)));
    replica.reopen().unwrap();
    assert_eq!(limit(&replica), held(2_000_000_000), "set as the service ends");
    let opening = replica.clone();
    *pause.lock().unwrap() = Some(Box::new(move || set(&opening, 3_000_000_000)));
    replica.reopen().unwrap();
    assert_eq!(limit(&replica), held(3_000_000_000), "set as the log is opened");
    set(&replica, 0);
    replica.reopen().unwrap();
    assert_eq!(limit(&replica), held(0), "lifted after");
}
