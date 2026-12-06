//! Databases served beside a server's default (RULES.md D1550, D1551). A
//! Hello names one, and its connection is of that database alone, with its
//! own users, credentials, settings, budget, workers and sink of events.
//! Opening and closing them, and their recovery failing, are tested in
//! `databases/opened.rs`.

mod opened;

use std::net::TcpStream;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use turborel::backup::{BackupTarget, MemoryTarget};
use turborel::db::{Database, OpenOptions};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::disk::store::{StoreFileSystem, StoreOptions};
use turborel::value::{Decimal, Value};
use turborel_client::connection::{self, Connection, Mechanism, Trust};
use turborel_client::scram::Scram;
use turborel_client::told::Offer;
use turborel_protocol::Request;
use turborel_server::auth::{Authenticator, Trust as Trusted};
use turborel_server::databases::Opened;
use turborel_server::password::Pbkdf2;
use turborel_server::scram::Scram as Scrammed;
use turborel_server::settings::{SCRAM_WITHOUT_TLS, WORKERS};

use crate::common::{FEW_ITERATIONS, Kept, Running, busy, done, rows, set, start, state};

/// How long a test waits for what comes.
const COMES: Duration = Duration::from_secs(20);

/// A database of its own, its events kept by `kept`, its owner OWNER.
pub(super) fn own(kept: &Kept) -> Database {
    let db = Database::new();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    db
}

/// `db` served by `server` as `name`, its clients proving who they are by
/// `authenticators`.
fn serve_by(server: &Running, name: &str, db: &Database, authenticators: Vec<Arc<dyn Authenticator>>) {
    server.databases.serve(name, Opened { database: db.clone(), authenticators }).unwrap();
}

/// `db` served by `server` as `name`, trusting clients of this machine.
pub(super) fn serve(server: &Running, name: &str, db: &Database) {
    serve_by(server, name, db, vec![Arc::new(Trusted)]);
}

/// A connection to `server` as `user`, proved by `mechanism`, of the
/// database `name`, or of the default for none.
fn by(server: &Running, name: Option<&str>, (user, mechanism): (&str, &mut dyn Mechanism)) -> connection::Result<Connection<TcpStream>> {
    let offer = name.map_or_else(Offer::default, |n| Offer::default().database(n));
    Connection::open_offering(TcpStream::connect(server.address).unwrap(), (user, mechanism), offer)
}

/// A connection to `server` as `user`, trusted, of the database `name`, or
/// of the default for none, committing each statement.
pub(super) fn to(server: &Running, name: Option<&str>, user: &str) -> connection::Result<Connection<TcpStream>> {
    let mut c = by(server, name, (user, &mut Trust))?;
    c.set_autocommit(true);
    Ok(c)
}

/// A Hello as OWNER, trusted, naming `database`.
pub(super) fn hello(database: &str) -> Request {
    hello_by(database, "trust")
}

/// A Hello as OWNER, by `mechanism`, naming `database`.
fn hello_by(database: &str, mechanism: &str) -> Request {
    Request::Hello {
        version: turborel_protocol::VERSION,
        user: "OWNER".into(),
        mechanism: mechanism.into(),
        initial: vec![],
        capabilities: vec![],
        attributes: Vec::new(),
        database: Some(database.into()),
        role: None,
    }
}

/// A server of a default owned by OWNER, its events kept by the second.
pub(super) fn home() -> (Database, Kept, Running) {
    let kept = Kept::default();
    let db = own(&kept);
    let server = start(&db, &[]);
    (db, kept, server)
}

/// Verifies: [EXTENSION] RULES.md D1550, D1551. A Hello names its database,
/// a regular name folded to upper case and a delimited one kept, and its
/// connection is of that database alone. A table made there is in no
/// other, nor in the default. Each shows its own connections in
/// CONNECTIONS. INFORMATION_SCHEMA.DATABASES on the default shows the
/// default's owner each database and its connections; a database served
/// beside the default has no such table.
#[test]
fn a_hello_names_the_database_its_connection_is_of() {
    let (_home_db, _, server) = home();
    let (sales, hr) = (own(&Kept::default()), own(&Kept::default()));
    serve(&server, "sales", &sales);
    serve(&server, "\"Hr\"", &hr);
    let mut a = to(&server, Some("Sales"), "X").unwrap();
    assert_eq!(done(&a.query("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap()), 0);
    assert_eq!(done(&a.query("INSERT INTO T VALUES (1)").unwrap()), 0);
    assert_eq!(rows(&a.query("SELECT K FROM T").unwrap()), ["1"]);
    let mut h = to(&server, Some("\"Hr\""), "X").unwrap();
    assert!(h.query("SELECT K FROM X.T").is_err(), "not in HR");
    let mut d = to(&server, None, "X").unwrap();
    assert!(d.query("SELECT K FROM X.T").is_err(), "not in the default");
    assert_eq!(state(&to(&server, Some("hr"), "X").err().unwrap()).0, "08004", "Hr is delimited, HR is another");
    let embedded = sales.session("X");
    assert_eq!(turborel_test_support::database::rows(&embedded, "SELECT K FROM T").unwrap(), ["1"]);
    let mut sales_owner = to(&server, Some("SALES"), "OWNER").unwrap();
    let count = "SELECT COUNT(*) FROM INFORMATION_SCHEMA.CONNECTIONS";
    assert_eq!(rows(&sales_owner.query(count).unwrap()), ["2"], "X and OWNER of SALES");
    let mut owner = to(&server, None, "OWNER").unwrap();
    assert_eq!(rows(&owner.query(count).unwrap()), ["2"], "X and OWNER of the default");
    let shown = "SELECT NAME, STATE, CONNECTIONS, DIRECTORY IS NULL FROM INFORMATION_SCHEMA.DATABASES ORDER BY NAME";
    assert_eq!(rows(&owner.query(shown).unwrap()), ["Hr,OPEN,1,TRUE", "SALES,OPEN,2,TRUE"], "given, of no directory");
    assert_eq!(rows(&d.query(shown).unwrap()), Vec::<String>::new(), "the owner's alone");
    assert!(sales_owner.query(shown).is_err(), "SALES names no other database");
}

/// Verifies: [EXTENSION] RULES.md D1550, D185. A Hello naming a database
/// the server does not serve, or a name that is no identifier, is refused
/// (SQLSTATE 08004) before its credentials are looked at, and told to the
/// default's sink as a login failed. A Hello naming none is of the
/// default, as a Hello of the first form, without the tag, ever was.
#[test]
fn a_hello_naming_no_database_served_is_refused() {
    let (_db, kept, server) = home();
    for name in ["NOPE", "two words", "select"] {
        let mut raw = server.raw();
        raw.send(&hello(name));
        let refused = raw.refusal();
        assert_eq!(state(&refused), ("08004", -919), "{name}: {}", refused.message);
    }
    assert_eq!(kept.of("LoginFailed").len(), 3, "{:?}", kept.all());
    let mut raw = server.raw();
    raw.hello("OWNER");
    let mut c = to(&server, None, "OWNER").unwrap();
    assert!(c.granted().has(turborel_protocol::capability::DATABASE), "granted to a client that asks");
    assert_eq!(rows(&c.query("VALUES 1").unwrap()), ["1"]);
}

/// Verifies: [EXTENSION] RULES.md D1551, D40. Each database's events go to
/// its own sink alone. A login failed in SALES is told to SALES's sink, and
/// neither to HR's nor to the default's. The default's sink is told each
/// database served, and a change of a setting in HR goes to HR's.
#[test]
fn events_go_to_their_own_database_sink() {
    let (_db, home_kept, server) = home();
    let (sales_kept, hr_kept) = (Kept::default(), Kept::default());
    let (sales, hr) = (own(&sales_kept), own(&hr_kept));
    serve(&server, "SALES", &sales);
    serve(&server, "HR", &hr);
    let opened = home_kept.of("Database");
    assert_eq!(opened, [r#"Database { name: "SALES", change: Opened }"#, r#"Database { name: "HR", change: Opened }"#]);
    let mut raw = server.raw();
    raw.send(&hello_by("SALES", "nonesuch"));
    assert_eq!(raw.refusal().sqlstate, "28000");
    assert_eq!(sales_kept.of("LoginFailed").len(), 1, "{:?}", sales_kept.all());
    assert!(hr_kept.of("LoginFailed").is_empty() && home_kept.of("LoginFailed").is_empty());
    let mut owner = to(&server, Some("HR"), "OWNER").unwrap();
    assert_eq!(done(&owner.query("SET DATABASE SERVER.IDLE_TIMEOUT_MS = 60000").unwrap()), 0);
    let changed = |kept: &Kept| kept.of("SettingChanged").iter().filter(|e| e.contains("IDLE_TIMEOUT_MS")).count();
    assert_eq!((changed(&hr_kept), changed(&sales_kept), changed(&home_kept)), (1, 0, 0));
}

/// Verifies: [EXTENSION] RULES.md D1551, D26, D43. Each database's users and
/// credentials are its own. ANN of SALES proves herself by her SALES
/// password, and that password does not prove ANN of HR, whose own does.
/// BOB, a user of SALES alone, is refused by HR (SQLSTATE 28000). A
/// password changed in SALES changes nothing in HR.
#[test]
fn users_and_credentials_do_not_cross() {
    let (_db, _, server) = home();
    let made = Pbkdf2::new(FEW_ITERATIONS);
    let (sales, hr) = (Database::new(), Database::new());
    for (db, users) in [(&sales, [("ANN", "sales-ann"), ("BOB", "sales-bob")]), (&hr, [("ANN", "hr-ann"), ("CAROL", "hr-carol")])] {
        for (user, password) in users {
            db.create_user(user, made.make(password).unwrap().as_bytes()).unwrap();
        }
        db.set_owner("ANN").unwrap();
    }
    for (name, db) in [("SALES", &sales), ("HR", &hr)] {
        let scram: Arc<dyn Authenticator> = Arc::new(Scrammed::new(db.clone(), &made).unwrap());
        serve_by(&server, name, db, vec![scram]);
        db.set_setting(SCRAM_WITHOUT_TLS, &Value::Char("ON".into())).unwrap();
    }
    let proved = |name: &str, user: &str, password: &str| {
        by(&server, Some(name), (user, &mut Scram::new(password).in_the_clear())).map(|c| c.authorization().to_owned())
    };
    assert_eq!(proved("SALES", "ann", "sales-ann").unwrap(), "ANN");
    assert_eq!(proved("HR", "ann", "hr-ann").unwrap(), "ANN");
    assert_eq!(state(&proved("HR", "ann", "sales-ann").unwrap_err()).0, "28000", "SALES's password");
    assert_eq!(state(&proved("HR", "bob", "sales-bob").unwrap_err()).0, "28000", "no BOB in HR");
    assert_eq!(state(&proved("SALES", "carol", "hr-carol").unwrap_err()).0, "28000", "no CAROL in SALES");
    assert_eq!(state(&proved("", "ann", "sales-ann").unwrap_err()).0, "08004", "no name is no database");
    let mut ann = by(&server, Some("SALES"), ("ANN", &mut Scram::new("sales-ann").in_the_clear())).unwrap();
    ann.set_autocommit(true);
    assert_eq!(done(&ann.query("ALTER USER ANN PASSWORD 'changed'").unwrap()), 0);
    assert_eq!(proved("SALES", "ann", "changed").unwrap(), "ANN");
    assert_eq!(state(&proved("HR", "ann", "changed").unwrap_err()).0, "28000", "HR's ANN is not changed");
    assert_eq!(proved("HR", "ann", "hr-ann").unwrap(), "ANN");
}

/// The value `n` of a whole-number setting.
fn bytes(n: usize) -> Value {
    Value::Exact(Decimal::new(i128::try_from(n).unwrap(), 0))
}

/// Verifies: [EXTENSION] RULES.md D1551, D38. Each database has its own
/// memory budget. SALES's, too small for its pool, refuses its statement
/// (SQLCODE -918), while HR and the default, of budgets of their own, make
/// their tables and run on. HR's budget is not lowered by SALES's.
#[test]
fn a_budget_exhausted_in_one_database_leaves_the_others_running() {
    const MIB: usize = 1 << 20;
    let (home_db, _, server) = home();
    let (sales, hr) = (own(&Kept::default()), own(&Kept::default()));
    serve(&server, "SALES", &sales);
    serve(&server, "HR", &hr);
    // Logged in first, its connection's charge held of the budget before
    // the budget falls below it (RULES.md D3910).
    let mut s = to(&server, Some("SALES"), "X").unwrap();
    sales.set_setting("MEMORY.BUDGET_BYTES", &bytes(3 * MIB)).unwrap();
    sales.set_setting("STORAGE.POOL_BYTES", &bytes(4 * MIB)).unwrap();
    let make = "CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)";
    let refused = s.query(make).unwrap_err();
    assert_eq!(state(&refused), ("TB918", -918), "{}", refused.message);
    let mut h = to(&server, Some("HR"), "X").unwrap();
    let mut d = to(&server, None, "X").unwrap();
    for c in [&mut h, &mut d] {
        assert_eq!(done(&c.query(make).unwrap()), 0);
        assert_eq!(done(&c.query("INSERT INTO T VALUES (1)").unwrap()), 0);
        assert_eq!(rows(&c.query("SELECT K FROM T").unwrap()), ["1"]);
    }
    assert_eq!((hr.memory().unwrap().0, home_db.memory().unwrap().0, sales.memory().unwrap().0), (1024 * MIB, 1024 * MIB, 3 * MIB));
    assert_eq!(state(&s.query(make).unwrap_err()).1, -918, "SALES goes on refusing, served still");
}

/// Verifies: [EXTENSION] RULES.md D1551, D290. Each database has its own
/// workers, SERVER.WORKERS its own. SALES's one worker held by a statement
/// waiting for a lock an embedded session of SALES holds, HR and the default, of one worker each too, run
/// their statements at once. Once the lock is let go SALES's statement
/// ends.
#[test]
fn workers_held_in_one_database_hold_none_of_another() {
    let (home_db, _, server) = home();
    let (sales, hr) = (own(&Kept::default()), own(&Kept::default()));
    serve(&server, "SALES", &sales);
    serve(&server, "HR", &hr);
    for db in [&home_db, &sales, &hr] {
        set(db, WORKERS, 1);
    }
    sales.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER, S CHARACTER(1))").unwrap();
    let holder = sales.session("X");
    holder.run("INSERT INTO T VALUES (1, 'a')").unwrap();
    holder.commit().unwrap();
    holder.run("UPDATE T SET S = 'b' WHERE K = 1").unwrap();
    let waiter = {
        let mut waiter = to(&server, Some("SALES"), "X").unwrap();
        thread::spawn(move || waiter.query("UPDATE T SET S = 'c' WHERE K = 1").map(|o| done(&o)))
    };
    let since = Instant::now();
    while busy(&sales, "OWNER") != "1" {
        assert!(since.elapsed() < COMES, "SALES's worker taken, its statement done: {}", waiter.is_finished());
        thread::sleep(Duration::from_millis(10));
    }
    for name in [Some("HR"), None] {
        let mut c = to(&server, name, "X").unwrap();
        assert_eq!(rows(&c.query("VALUES 7").unwrap()), ["7"], "{name:?} runs");
    }
    assert_eq!(busy(&sales, "OWNER"), "1", "SALES's worker held still");
    holder.rollback().unwrap();
    assert_eq!(waiter.join().unwrap().unwrap(), 0, "it ends once the lock is let go");
}

/// Verifies: [EXTENSION] RULES.md D1551, D1031. A debugger attaches to a
/// session of its own database alone. SALES's owner attaches to X of
/// SALES; HR's owner, though it may debug every session of HR, is refused
/// one of SALES as of no such connection (SQLSTATE 08003), and a
/// connection's ID is the one its own database's CONNECTIONS shows.
#[test]
fn a_debugger_attaches_within_its_own_database() {
    let (_db, _, server) = home();
    let (sales, hr) = (own(&Kept::default()), own(&Kept::default()));
    serve(&server, "SALES", &sales);
    serve(&server, "HR", &hr);
    let mut x = to(&server, Some("SALES"), "X").unwrap();
    let mut sales_owner = to(&server, Some("SALES"), "OWNER").unwrap();
    let mut hr_owner = to(&server, Some("HR"), "OWNER").unwrap();
    let x_id = x.debug_id().unwrap();
    let sql = "SELECT ID FROM INFORMATION_SCHEMA.CONNECTIONS WHERE USER_NAME = 'X'";
    assert_eq!(rows(&sales_owner.query(sql).unwrap()), [x_id.to_string()]);
    assert_eq!(rows(&hr_owner.query(sql).unwrap()), Vec::<String>::new(), "HR shows none of SALES's");
    let hr_id = hr_owner.debug_id().unwrap();
    for id in [x_id, sales_owner.debug_id().unwrap()].into_iter().filter(|id| *id != hr_id) {
        assert_eq!(state(&hr_owner.debug_attach(id).unwrap_err()).0, "08003", "SALES's {id}");
    }
    assert!(!hr_owner.is_lost());
    sales_owner.debug_attach(x_id).unwrap();
    assert!(sales_owner.debug_stack().unwrap().is_none(), "attached, the target runs");
    sales_owner.debug_detach().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D1551, D229. A host plug-in's failure
/// that stops SALES's node fails SALES alone. Its connection is ended, a
/// Hello naming it is refused (SQLSTATE 08004), and the default's sink is
/// told it failed, with why, while HR and the default are served on.
#[test]
fn a_database_whose_node_stops_fails_alone() {
    let (_db, home_kept, server) = home();
    let (sales, hr) = (own(&Kept::default()), own(&Kept::default()));
    serve(&server, "SALES", &sales);
    serve(&server, "HR", &hr);
    let mut s = to(&server, Some("SALES"), "X").unwrap();
    assert_eq!(rows(&s.query("VALUES 1").unwrap()), ["1"]);
    sales.stop_node("the host plug-in died").unwrap();
    let since = Instant::now();
    while !home_kept.of("Database").iter().any(|e| e.contains("SALES") && e.contains("Failed") && e.contains("plug-in died")) {
        assert!(since.elapsed() < COMES, "SALES failed: {:?}", home_kept.of("Database"));
        thread::sleep(Duration::from_millis(10));
    }
    assert!(s.query("VALUES 1").is_err(), "its connection ended");
    let mut raw = server.raw();
    raw.send(&hello("SALES"));
    assert_eq!(state(&raw.refusal()).0, "08004");
    for name in [Some("HR"), None] {
        assert_eq!(rows(&to(&server, name, "X").unwrap().query("VALUES 2").unwrap()), ["2"], "{name:?} served on");
    }
}

/// A database in /db of `store`, opened by an opener of its own, with
/// OWNER its owner once `owned`.
fn on_store(store: &Arc<dyn BackupTarget>, owned: bool) -> Database {
    let options = StoreOptions { cache_bytes: 1 << 20, local: Arc::new(MemoryFileSystem::new()), budget: None };
    let fs: Arc<dyn FileSystem> = Arc::new(StoreFileSystem::new(Arc::clone(store), options).unwrap());
    let db = Database::new();
    db.open_files(&fs, std::path::Path::new("/db"), &OpenOptions::default()).unwrap();
    if owned {
        db.create_user("OWNER", b"x").unwrap();
        db.set_owner("OWNER").unwrap();
        db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap();
    }
    db
}

/// Verifies: [DESIGN] RULES.md D3541, D1551. A database kept on a store and
/// served beside the default is fenced as a second opener claims its space.
/// Its own sessions are refused every statement then, SERVER's read too,
/// with SQLSTATE TBS01, as a removed member refuses every statement with
/// TBR04 and serves no view (RULES.md D3331). So the default's owner reads
/// its claim in INFORMATION_SCHEMA.DATABASES, HOLDING and then FENCED, and
/// a database off a store shows NULL there. The wait is bounded only to
/// turn a hang into a failure.
#[test]
fn the_default_shows_a_database_fenced_that_refuses_its_own_reads() {
    let (_home_db, _, server) = home();
    let store: Arc<dyn BackupTarget> = Arc::new(MemoryTarget::new("memory:fenced"));
    let kept = on_store(&store, true);
    kept.set_setting("STORAGE.FENCE_CHECK_MS", &Value::Exact(Decimal::new(10, 0))).unwrap();
    serve(&server, "KEPT", &kept);
    serve(&server, "PLAIN", &own(&Kept::default()));
    let mut owner = to(&server, None, "OWNER").unwrap();
    let shown = "SELECT NAME, COALESCE(STORE_STATE, 'NONE') FROM INFORMATION_SCHEMA.DATABASES ORDER BY NAME";
    assert_eq!(rows(&owner.query(shown).unwrap()), ["KEPT,HOLDING", "PLAIN,NONE"], "the claim held, none off a store");
    let mut its_own = to(&server, Some("KEPT"), "OWNER").unwrap();
    assert_eq!(rows(&its_own.query("SELECT STORE_STATE FROM INFORMATION_SCHEMA.SERVER").unwrap()), ["HOLDING"]);
    let _second = on_store(&store, false);
    let began = Instant::now();
    let fenced = "SELECT STORE_STATE FROM INFORMATION_SCHEMA.DATABASES WHERE NAME = 'KEPT'";
    while rows(&owner.query(fenced).unwrap()) != ["FENCED"] {
        assert!(began.elapsed() < COMES, "the look found no fence");
        thread::sleep(Duration::from_millis(5));
    }
    let refused = its_own.query("SELECT STORE_STATE FROM INFORMATION_SCHEMA.SERVER").unwrap_err();
    assert_eq!(state(&refused), ("TBS01", -917), "SERVER's read refused as every statement is");
}
