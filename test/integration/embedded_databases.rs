//! Several databases embedded in one process (RULES.md D1551). Each
//! `Database` is a database of its own, sharing no state with another:
//! its catalog, users, owner, settings, memory budget and sink of events
//! are its own, and one closed leaves the others open.

use turborel::db::{Database, ServedDatabases};
use turborel::error::{Code, SqlError, SqlState};
use turborel::value::{Decimal, Value};

use crate::common::{Kept, Scratch, rows};

/// One mebibyte.
const MIB: usize = 1 << 20;

/// Verifies: [EXTENSION] RULES.md D1551, D38, D40. Two databases embedded
/// in one process, each kept in a directory of its own, share nothing. A
/// table, a user and an owner made in A are not in B. A setting and a
/// memory budget set in A leave B's as they were. A's events go to A's
/// sink alone. A closed, B runs on, and A opened again holds its row.
#[test]
fn embedded_databases_share_nothing() {
    let (a_kept, b_kept) = (Kept::default(), Kept::default());
    let scratch = Scratch::new("embedded-databases");
    let (a, b) = (Database::open(&scratch.path("a")).unwrap(), Database::open(&scratch.path("b")).unwrap());
    a.set_diagnostics(Box::new(a_kept.clone())).unwrap();
    b.set_diagnostics(Box::new(b_kept.clone())).unwrap();
    a.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap();
    let x = a.session("X");
    x.run("INSERT INTO T VALUES (1)").unwrap();
    x.commit().unwrap();
    assert_eq!(rows(&x, "SELECT K FROM T").unwrap(), ["1"]);
    assert!(rows(&b.session("X"), "SELECT K FROM X.T").is_err(), "no T in B");
    a.create_user("ANN", b"verifier").unwrap();
    a.set_owner("ANN").unwrap();
    assert_eq!((a.is_user("ANN").unwrap(), b.is_user("ANN").unwrap()), (true, false));
    assert_eq!((a.owner().unwrap().as_deref(), b.owner().unwrap()), (Some("ANN"), None));
    let wait = |db: &Database| db.setting("LOCKS.WAIT").unwrap().to_string().trim().to_owned();
    let before = wait(&b);
    a.set_setting("LOCKS.WAIT", &Value::Char(if before == "ON" { "OFF" } else { "ON" }.into())).unwrap();
    assert_ne!(wait(&a), before);
    assert_eq!(wait(&b), before, "B's setting as it was");
    a.set_setting("MEMORY.BUDGET_BYTES", &Value::Exact(Decimal::new(256 * 1024 * 1024, 0))).unwrap();
    assert_eq!((a.memory().unwrap().0, b.memory().unwrap().0), (256 * MIB, 1024 * MIB));
    let users = |kept: &Kept| kept.taken().iter().filter(|(_, e)| e.starts_with("UserChanged")).count();
    assert_eq!((users(&a_kept), users(&b_kept)), (1, 0), "A's event to A's sink alone");
    drop(x);
    a.close().unwrap();
    b.schema("CREATE SCHEMA AUTHORIZATION Y CREATE TABLE U (K INTEGER)").unwrap();
    let y = b.session("Y");
    y.run("INSERT INTO U VALUES (2)").unwrap();
    assert_eq!(rows(&y, "SELECT K FROM U").unwrap(), ["2"], "B runs on");
    drop(a);
    let again = Database::open(&scratch.path("a")).unwrap();
    assert_eq!(rows(&again.session("X"), "SELECT K FROM T").unwrap(), ["1"], "A's row kept");
}

/// A test-local `ServedDatabases` (RULES.md D6) that lists SALES alone,
/// keeping what it was asked.
#[derive(Clone, Default)]
struct Asked(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

impl Asked {
    fn asked(&self, what: &str, name: &str) -> turborel::error::Result<()> {
        self.0.lock().unwrap().push(format!("{what} {name}"));
        if name == "SALES" {
            return Ok(());
        }
        let msg = format!("[EXTENSION] no database {name}");
        Err(SqlError::new(Code::Connection, msg).with_state(SqlState::CONNECTION_DOES_NOT_EXIST))
    }
}

impl ServedDatabases for Asked {
    fn name(&self) -> &'static str {
        "asked"
    }
    fn open(&self, name: &str) -> turborel::error::Result<()> {
        self.asked("open", name)
    }
    fn close(&self, name: &str) -> turborel::error::Result<()> {
        self.asked("close", name)
    }
}

/// Verifies: [EXTENSION] RULES.md D1552. OPEN DATABASE and CLOSE DATABASE
/// are run by the owner alone (SQLCODE -104), nothing asked, through what
/// the server registered, a regular name folded to upper case and a
/// delimited one kept. With none registered they are refused (SQLSTATE
/// 08003), the position of the name given.
#[test]
fn open_and_close_database_reach_the_server() {
    let db = Database::new();
    db.create_user("ANN", b"").unwrap();
    db.set_owner("ANN").unwrap();
    let ann = db.session("ANN");
    let refused = ann.run("OPEN DATABASE sales").unwrap_err();
    assert_eq!((refused.sqlstate().as_str(), refused.pos), ("08003", Some(14)), "no server");
    let asked = Asked::default();
    db.set_served_databases(Box::new(asked.clone())).unwrap();
    assert_eq!(db.session("BOB").run("CLOSE DATABASE SALES").unwrap_err().code, Code::Privilege);
    ann.run("OPEN DATABASE sales").unwrap();
    ann.run("close database \"SALES\"").unwrap();
    assert_eq!(ann.run("CLOSE DATABASE \"Hr\"").unwrap_err().sqlstate().as_str(), "08003");
    assert_eq!(*asked.0.lock().unwrap(), ["open SALES", "close SALES", "close Hr"]);
}
