//! A user's limits (RULES.md D1485, D1486). Set by CREATE USER and ALTER
//! USER, shown in INFORMATION_SCHEMA.USERS, kept with the users across a
//! checkpoint and a crash, and each STATEMENT LIMIT refusing a statement of
//! the user's past it.

use std::sync::Arc;
use std::thread;

use turborel::db::{Credentials, Database, OpenOptions, Opened, Session, UserLimits};
use turborel::error::{Code, Result};
use turborel::txn::LockWait;
use turborel::value::{DataType, Spelled, Value};

use crate::common::{LOCKING, LockingEngine, Scratch, after_crash, dynamic_host, exec, rows, until_waiting};

/// A credentials plug-in whose verifier is the password as given. A
/// test-local plug-in (RULES.md D6); no real one is so weak.
struct Plain;

impl Credentials for Plain {
    fn name(&self) -> &'static str {
        "plain"
    }
    fn verifier(&self, _user: &str, password: &str) -> Result<Vec<u8>> {
        Ok(password.as_bytes().to_vec())
    }
}

/// What USERS shows of each user's limits, in order of name.
const SHOWN: &str = "SELECT USER_NAME, CONNECTION_LIMIT, STATEMENT_LIMIT, WORKER_LIMIT FROM INFORMATION_SCHEMA.USERS ORDER BY USER_NAME";

/// A database owned by OWNER, which makes users of passwords as given.
fn owned() -> Database {
    let db = Database::new();
    db.set_credentials(Box::new(Plain)).unwrap();
    db.create_user("OWNER", b"").unwrap();
    db
}

/// The rows of `sql` in `s`, its transaction then ended, so a user
/// statement may follow.
fn shown(s: &Session, sql: &str) -> Vec<String> {
    let got = rows(s, sql).unwrap();
    s.commit().unwrap();
    got
}

/// Verifies: [EXTENSION] RULES.md D1485. CREATE USER gives a user limits,
/// in any order, and USERS shows them, null where it has none. ALTER USER
/// sets those it names, takes away those NO names, and leaves the others.
/// A limit may be 0. A user dropped has no limits, and one created again
/// of its name has none. The API sets and reads them too.
#[test]
fn limits_are_set_by_statement_and_shown() {
    let db = owned();
    let s = db.session("OWNER");
    exec(&s, "CREATE USER BOB PASSWORD 'x' STATEMENT LIMIT 2 CONNECTION LIMIT 5").unwrap();
    exec(&s, "CREATE USER CAROL PASSWORD 'x'").unwrap();
    assert_eq!(shown(&s, SHOWN), ["BOB,5,2,NULL", "CAROL,NULL,NULL,NULL", "OWNER,NULL,NULL,NULL"]);
    exec(&s, "ALTER USER BOB WORKER LIMIT 0 NO CONNECTION LIMIT").unwrap();
    assert_eq!(db.user_limits("BOB").unwrap(), UserLimits { connections: None, statements: Some(2), workers: Some(0) });
    exec(&s, "ALTER USER CAROL CONNECTION LIMIT 1").unwrap();
    assert_eq!(shown(&s, SHOWN), ["BOB,NULL,2,0", "CAROL,1,NULL,NULL", "OWNER,NULL,NULL,NULL"]);
    exec(&s, "DROP USER BOB").unwrap();
    exec(&s, "CREATE USER BOB PASSWORD 'y'").unwrap();
    assert!(db.user_limits("BOB").unwrap().is_none(), "dropped with its user");
    db.set_user_limits("BOB", UserLimits { statements: Some(7), ..UserLimits::default() }).unwrap();
    assert_eq!(shown(&s, SHOWN)[0], "BOB,NULL,7,NULL");
    assert!(db.user_limits("NOPE").unwrap().is_none(), "no user has none");
}

/// Verifies: [EXTENSION] RULES.md D1485, D43. A limit is refused, nothing
/// changed, past its syntax (SQLCODE -102): LIMIT or its number missing, a
/// resource unknown, NO before none, a number too large. A resource named
/// twice (-103) is refused at the second. So is a user unknown (-103),
/// placed at its identifier, and a user statement of any but the owner
/// (-104). The API refuses a user unknown too.
#[test]
fn limits_are_refused_saying_why() {
    let db = owned();
    let s = db.session("OWNER");
    exec(&s, "CREATE USER BOB PASSWORD 'x'").unwrap();
    for wrong in [
        "ALTER USER BOB STATEMENT LIMIT",
        "ALTER USER BOB STATEMENT 2",
        "ALTER USER BOB SESSION LIMIT 2",
        "ALTER USER BOB NO LIMIT",
        "ALTER USER BOB NO",
        "ALTER USER BOB CONNECTION LIMIT 99999999999",
        "ALTER USER BOB CONNECTION LIMIT -1",
        "CREATE USER DAVE PASSWORD 'x' WORKER LIMIT",
    ] {
        let failed = exec(&s, wrong).unwrap_err();
        assert!(matches!(failed, Code::Syntax | Code::Unsupported), "{wrong}: {failed:?}");
    }
    let twice = s.run("ALTER USER BOB STATEMENT LIMIT 1 NO STATEMENT LIMIT").unwrap_err();
    assert_eq!((twice.code, twice.pos), (Code::SyntaxRule, Some(33)), "at the second");
    let unknown = s.run("ALTER USER NOPE STATEMENT LIMIT 1").unwrap_err();
    assert_eq!((unknown.code, unknown.pos), (Code::SyntaxRule, Some(11)));
    assert_eq!(exec(&db.session("BOB"), "ALTER USER BOB STATEMENT LIMIT 1"), Err(Code::Privilege));
    assert_eq!(db.set_user_limits("NOPE", UserLimits::default()).unwrap_err().code, Code::SyntaxRule);
    assert!(db.user_limits("BOB").unwrap().is_none(), "nothing changed");
    assert_eq!(db.users().unwrap(), ["BOB", "OWNER"], "DAVE not made");
}

/// Verifies: [EXTENSION] RULES.md D1485, D25. A user's limits are kept with
/// it. After a crash, those set before a checkpoint come back from it,
/// those set after from the log, a user dropped with its limits among
/// them; and all from a checkpoint taken once recovered, after a second
/// crash.
#[test]
fn limits_survive_a_crash() {
    let scratch = Scratch::new("user-limits-crash");
    let dir = scratch.path("db");
    let open = || {
        let db = Database::new();
        let opened = db.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
        (db, opened)
    };
    let (db, _) = open();
    let limited = |n: u32| UserLimits { connections: Some(n), statements: Some(0), workers: None };
    db.create_user_limited("ANN", b"x", limited(1)).unwrap();
    db.create_user_limited("BOB", b"x", limited(2)).unwrap();
    db.checkpoint().unwrap();
    db.set_user_limits("ANN", limited(3)).unwrap();
    db.create_user_limited("CAROL", b"x", limited(4)).unwrap();
    db.drop_user("BOB").unwrap();
    drop(db);
    let (db, opened) = open();
    assert!(matches!(opened, Opened::Recovered(_)), "{opened:?}");
    let all = |db: &Database| ["ANN", "BOB", "CAROL"].map(|u| db.user_limits(u).unwrap());
    assert_eq!(all(&db), [limited(3), UserLimits::default(), limited(4)]);
    db.checkpoint().unwrap();
    drop(db);
    let (db, _) = open();
    assert_eq!(all(&db), [limited(3), UserLimits::default(), limited(4)]);
}

/// A database owned by OWNER whose table `T` BOB writes, and BOB's
/// STATEMENT LIMIT of 1. `T` is a locking engine's, and statements wait
/// for its lock. The owner's session holds the lock BOB's first session
/// then waits for.
fn waited_for() -> (Arc<Database>, Session) {
    let db = Arc::new(owned());
    db.register_engine(Box::new(LockingEngine)).unwrap();
    db.place_table("OWNER.T", LOCKING).unwrap();
    db.set_lock_wait(LockWait::Wait).unwrap();
    let owner = db.session("OWNER");
    exec(&owner, "CREATE USER BOB PASSWORD 'x' STATEMENT LIMIT 1").unwrap();
    exec(&owner, "CREATE USER CAROL PASSWORD 'x'").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION OWNER CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY) GRANT ALL PRIVILEGES ON T TO PUBLIC")
        .unwrap();
    exec(&owner, "INSERT INTO T VALUES (1)").unwrap();
    (db, owner)
}

/// Verifies: [EXTENSION] RULES.md D1486. While one of BOB's statements
/// runs, here waiting for the lock its owner holds, BOB's other session is
/// refused a statement past its STATEMENT LIMIT of 1 (SQLCODE -918), saying
/// so, and a cursor opened too. It may still end its transaction, close
/// what it opened and read its diagnostics. Another user's statements run.
/// Once the first ends, BOB's next statement runs. A limit lowered to 0
/// refuses each statement; taken away, it refuses none. MC/DC of the
/// refusal is the limit reached (refused) against not (run).
#[test]
fn a_statement_past_its_users_statement_limit_is_refused() {
    let (db, owner) = waited_for();
    let waiting = {
        let db = Arc::clone(&db);
        thread::spawn(move || {
            let s = db.session("BOB");
            let done = exec(&s, "INSERT INTO OWNER.T VALUES (1)");
            s.commit().unwrap();
            done
        })
    };
    until_waiting(&db, 1);
    let bob = db.session("BOB");
    let refused = bob.run("INSERT INTO OWNER.T VALUES (2)").unwrap_err();
    assert_eq!(refused.code, Code::Resources);
    assert!(refused.msg.contains("STATEMENT LIMIT"), "{}", refused.msg);
    assert_eq!(bob.open_cursor("SELECT K FROM OWNER.T").err().map(|e| e.code), Some(Code::Resources), "a cursor opened");
    let mut number = dynamic_host().declare("N", DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Numeric }, Value::Null);
    bob.execute("GET DIAGNOSTICS N = NUMBER", &mut number).unwrap();
    for uncounted in ["COMMIT", "ROLLBACK"] {
        exec(&bob, uncounted).unwrap();
    }
    assert_eq!(rows(&db.session("CAROL"), "VALUES 1"), Ok(vec!["1".to_owned()]), "another user's");
    owner.rollback().unwrap();
    assert_eq!(waiting.join().unwrap().map(|_| ()), Ok(()), "the first ran on");
    assert_eq!(rows(&bob, "SELECT K FROM OWNER.T"), Ok(vec!["1".to_owned()]), "under the limit once it ended");
    bob.commit().unwrap();
    exec(&owner, "ALTER USER BOB STATEMENT LIMIT 0").unwrap();
    assert_eq!(exec(&bob, "INSERT INTO OWNER.T VALUES (2)"), Err(Code::Resources), "lowered to 0");
    exec(&owner, "ALTER USER BOB NO STATEMENT LIMIT").unwrap();
    assert_eq!(rows(&bob, "SELECT K FROM OWNER.T"), Ok(vec!["1".to_owned()]), "taken away");
}

/// Verifies: [EXTENSION] RULES.md D1486. A STATEMENT LIMIT lowered below
/// what its user runs leaves the statement running. It runs on to its end,
/// and the user's next statement is refused while the limit stays below
/// what it runs.
#[test]
fn a_limit_lowered_leaves_what_runs_running() {
    let (db, owner) = waited_for();
    exec(&owner, "COMMIT").unwrap();
    let holder = db.session("CAROL");
    exec(&holder, "DELETE FROM OWNER.T").unwrap();
    let waiting = {
        let db = Arc::clone(&db);
        thread::spawn(move || exec(&db.session("BOB"), "INSERT INTO OWNER.T VALUES (1)"))
    };
    until_waiting(&db, 1);
    db.set_user_limits("BOB", UserLimits { statements: Some(0), ..UserLimits::default() }).unwrap();
    holder.rollback().unwrap();
    assert_eq!(waiting.join().unwrap().map(|_| ()), Err(Code::Constraint), "it ran on, to its own end");
    assert_eq!(exec(&db.session("BOB"), "INSERT INTO OWNER.T VALUES (2)"), Err(Code::Resources));
}
