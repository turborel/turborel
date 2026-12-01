//! Fixtures of the tests of a user's limits (RULES.md D1485, D1486). A
//! database owned by OWNER whose users have passwords, and a statement of
//! BOB's held waiting for a lock while the test runs others.

use std::sync::Arc;
use std::thread::{self, JoinHandle};

use turborel::db::{Credentials, Database, Session};
use turborel::error::{Code, Result};
use turborel::txn::LockWait;

use super::{LOCKING, LockingEngine, exec};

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

/// A database owned by OWNER, which makes users of passwords as given.
pub fn limited_owned() -> Database {
    let db = Database::new();
    db.set_credentials(Box::new(Plain)).unwrap();
    db.create_user("OWNER", b"").unwrap();
    db
}

/// A database owned by OWNER whose table `T` BOB writes, and BOB's
/// STATEMENT LIMIT of 1. `T` is a locking engine's, and statements wait
/// for its lock. The owner's session holds the lock BOB's first session
/// then waits for.
pub fn waited_for() -> (Arc<Database>, Session) {
    let db = Arc::new(limited_owned());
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

/// BOB's statement, run on a thread of its own, which waits for the lock
/// on `T` its owner holds and then commits.
pub fn bob_waits(db: &Arc<Database>) -> JoinHandle<std::result::Result<(), Code>> {
    let db = Arc::clone(db);
    thread::spawn(move || {
        let s = db.session("BOB");
        let done = exec(&s, "INSERT INTO OWNER.T VALUES (1)").map(|_| ());
        s.commit().unwrap();
        done
    })
}
