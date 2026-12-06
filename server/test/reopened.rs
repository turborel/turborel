//! Logins across a reopen (RULES.md D1427). A database following its
//! primary's log may be opened again in place while a login's exchange
//! runs, between its first message and its last. It then rejects the
//! login as a connection to make again (SQLSTATE 08T02). It never refuses
//! it as a wrong password (28000), and counts no failure against its
//! address. A login begun after the reopen is taken. A Hello's login and a
//! ChangeUser's are tested alike, each driven message by message, so the
//! reopen falls where the test puts it. One accepted is rejected alike if
//! the reopen falls after its session is made.

use std::io::Write;
use std::net::{IpAddr, Ipv4Addr};
use std::num::NonZeroU32;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use turborel::db::{Database, LogStorage, OpenOptions, OpenedLog, Standby, StorePlace};
use turborel::diagnostics::{Diagnostics, Event};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::Result;
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::value::Value;
use turborel_protocol::capability::CHANGE_USER;
use turborel_protocol::scram::Client;
use turborel_protocol::{Reply, Request, VERSION};
use turborel_server::auth::{Authenticator, Exchange, Peer, Step};
use turborel_server::password::Pbkdf2;
use turborel_server::scram::{MECHANISM, Scram};
use turborel_server::settings::{self, SCRAM_WITHOUT_TLS};
use turborel_test_support::server::Raw;

use crate::common::{Running, start_with, state};

/// The directory of the following database.
const DIR: &str = "/db";

/// The logins in a row `rejected_across_reopens` has rejected before the
/// one it takes.
const ACROSS: u32 = 5;

/// Where the tests' clients connect from, as the server counts failed
/// logins.
const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

/// How long a test waits for a reopen to reach its log, for the reply
/// while it is held there, and to be let go.
const HELD: Duration = Duration::from_secs(30);

/// A log storage giving the primary's log, as a replica's driver gives
/// its own. The database's directory holds no log of its own.
struct Given(Arc<MemoryLog>);

impl LogStorage for Given {
    fn name(&self) -> &'static str {
        "given"
    }
    fn open(&self, _place: &StorePlace<'_>) -> Result<Option<OpenedLog>> {
        Ok(Some(OpenedLog { log: Arc::clone(&self.0) as Arc<dyn Log>, cut: 0_u64 }))
    }
    fn exists(&self, _place: &StorePlace<'_>) -> Result<bool> {
        Ok(false)
    }
    fn create(&self, _place: &StorePlace<'_>) -> Result<Arc<dyn Log>> {
        Ok(Arc::clone(&self.0) as Arc<dyn Log>)
    }
}

/// A log storage as `Given`, whose next open once `armed` says it has
/// begun and waits to be let go. A reopen in place is so held while it
/// runs, and the test sends what it will meanwhile.
struct Holding {
    log: Arc<MemoryLog>,
    armed: Arc<AtomicBool>,
    begun: Mutex<mpsc::Sender<()>>,
    let_go: Mutex<mpsc::Receiver<()>>,
}

impl Holding {
    /// The log, once let go if this open is the one armed.
    fn held(&self) -> Arc<dyn Log> {
        if self.armed.swap(false, Ordering::AcqRel) {
            self.begun.lock().unwrap().send(()).unwrap();
            self.let_go.lock().unwrap().recv_timeout(HELD).unwrap();
        }
        Arc::clone(&self.log) as Arc<dyn Log>
    }
}

impl LogStorage for Holding {
    fn name(&self) -> &'static str {
        "holding"
    }
    fn open(&self, _place: &StorePlace<'_>) -> Result<Option<OpenedLog>> {
        Ok(Some(OpenedLog { log: self.held(), cut: 0_u64 }))
    }
    fn exists(&self, _place: &StorePlace<'_>) -> Result<bool> {
        Ok(false)
    }
    fn create(&self, _place: &StorePlace<'_>) -> Result<Arc<dyn Log>> {
        Ok(self.held())
    }
}

/// The mechanism of `Twice`.
const TWICE: &str = "twice";

/// The mechanism `twice`, a test's own (RULES.md D6). It sends a challenge,
/// then takes the user named whatever the answer. So the step that accepts
/// falls where the test puts it.
struct Twice;

/// An exchange of `Twice`.
struct Twiced {
    user: String,
    challenged: bool,
}

impl Authenticator for Twice {
    fn mechanism(&self) -> &'static str {
        TWICE
    }
    fn begin(&self, user: &str, _: &Peer) -> Box<dyn Exchange> {
        Box::new(Twiced { user: user.to_owned(), challenged: false })
    }
}

impl Exchange for Twiced {
    fn step(&mut self, _: &[u8]) -> Step {
        if self.challenged {
            return Step::Accept(self.user.clone());
        }
        self.challenged = true;
        Step::Challenge(b"again".to_vec())
    }
}

/// A server of a database following a primary's log, given its records,
/// which make the user ANN, password "ann's", proved by SCRAM-SHA-256
/// over plain TCP, the owner, and the user B, whose default role R is not
/// granted it, so each session of B passes R over. It is checkpointed, so
/// opened again in place it holds both still.
fn following() -> (Database, Running) {
    following_by(|log| Box::new(Given(log)), vec![])
}

/// As `following`, its log storage made by `storage` of the primary's log,
/// and `more` authenticators served beside SCRAM.
fn following_by(storage: impl FnOnce(Arc<MemoryLog>) -> Box<dyn LogStorage>, more: Vec<Arc<dyn Authenticator>>) -> (Database, Running) {
    let log = Arc::new(MemoryLog::new());
    let primary = Database::new();
    primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    let made = Pbkdf2::new(NonZeroU32::new(4096).unwrap());
    primary.create_user("ANN", made.make("ann's").unwrap().as_bytes()).unwrap();
    primary.create_user("B", made.make("b's").unwrap().as_bytes()).unwrap();
    let owner = primary.session("ANN");
    owner.run("CREATE ROLE R").unwrap();
    owner.commit().unwrap();
    primary.set_default_role("B", Some("R")).unwrap();
    let db = Database::new();
    db.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into())).unwrap();
    // Set before it follows, as it then takes no change (RULES.md D57).
    settings::declare(&db).unwrap();
    db.set_setting(SCRAM_WITHOUT_TLS, &Value::Char("ON".into())).unwrap();
    db.set_log_storage(storage(Arc::clone(&log))).unwrap();
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let holds = db.open_following(&fs, Path::new(DIR), &OpenOptions::default()).unwrap();
    let records: Vec<_> = log.read_from(Lsn(holds.0 + 1_u64)).collect();
    Standby::replay(&db, &mut records.into_iter()).unwrap();
    db.checkpoint().unwrap();
    let scram = Scram::new(db.clone(), &made).unwrap();
    let mut authenticators: Vec<Arc<dyn Authenticator>> = vec![Arc::new(scram)];
    authenticators.extend(more);
    let server = start_with(&db, &[], authenticators);
    (db, server)
}

/// Deposes `db` and opens it again in place, as a view change does.
fn reopened(db: &Database) {
    db.depose().unwrap();
    db.reopen().unwrap();
}

/// How a login is begun.
#[derive(Clone, Copy, Debug)]
enum Way {
    /// By the connection's Hello.
    Hello,
    /// By a ChangeUser, the connection logged in first, trusted, as X.
    ChangeUser,
}

/// A login to `server` as ANN by SCRAM-SHA-256, begun the `way` given,
/// `client` making its first message. It returns the connection and the
/// server-first.
fn begun(server: &Running, way: Way, client: &mut Client) -> (Raw, Vec<u8>) {
    let mut raw = server.raw();
    let initial = client.first("abcdefgh");
    let (user, mechanism) = ("ann".to_owned(), MECHANISM.to_owned());
    match way {
        Way::Hello => {
            raw.send(&Request::Hello {
                version: VERSION,
                user,
                mechanism,
                initial,
                capabilities: vec![],
                attributes: vec![],
                database: None,
                role: None,
            });
        }
        Way::ChangeUser => {
            let capabilities = vec![CHANGE_USER.to_owned()];
            let hello = Request::Hello {
                version: VERSION,
                user: "X".into(),
                mechanism: "trust".into(),
                initial: vec![],
                capabilities,
                attributes: vec![],
                database: None,
                role: None,
            };
            raw.send(&hello);
            assert!(matches!(raw.receive(), Some(Reply::Ready { .. })), "logged in as X first");
            raw.send(&Request::ChangeUser { user, mechanism, initial, role: None });
        }
    }
    let server_first = match raw.receive() {
        Some(Reply::Challenge(server_first)) => server_first,
        other => panic!("{way:?}: no server-first, but {other:?}"),
    };
    (raw, server_first)
}

/// The reply to `client`'s proof, sent on `raw` in answer to
/// `server_first`.
fn answered(raw: &mut Raw, client: &mut Client, server_first: &[u8]) -> Option<Reply> {
    raw.send(&Request::Answer(client.answer(server_first).unwrap()));
    raw.receive()
}

/// Logs in as ANN, the `way` given, across reopens of a following
/// database, then after, as `rejected_across_reopens_by_hello` says.
fn rejected_across_reopens(way: Way) {
    let (db, server) = following();
    for n in 0..ACROSS {
        let mut wrong = Client::new("", "bob's");
        let (mut raw, server_first) = begun(&server, way, &mut wrong);
        reopened(&db);
        let Some(Reply::Error(rejected)) = answered(&mut raw, &mut wrong, &server_first) else { panic!("{n}: not rejected") };
        assert_eq!(state(&rejected), ("08T02", -919), "{way:?} {n}: {}", rejected.message);
        assert!(rejected.message.contains("connect again"), "{}", rejected.message);
        assert!(raw.receive().is_none(), "closed after");
    }
    let mut right = Client::new("", "ann's");
    assert_eq!(server.logins.failures_from(LOOPBACK), 0, "{way:?}: no failure counted");
    let (mut raw, server_first) = begun(&server, way, &mut right);
    let Some(Reply::Challenge(server_final)) = answered(&mut raw, &mut right, &server_first) else { panic!("no server-final") };
    right.verify(&server_final).unwrap();
    raw.send(&Request::Answer(vec![]));
    let Some(Reply::Ready { authorization, .. }) = raw.receive() else { panic!("{way:?}: not taken after the reopen") };
    assert_eq!(authorization, "ANN");
    let mut wrong = Client::new("", "bob's");
    let (mut raw, server_first) = begun(&server, way, &mut wrong);
    let Some(Reply::Error(refused)) = answered(&mut raw, &mut wrong, &server_first) else { panic!("not refused") };
    assert_eq!(state(&refused), ("28000", -919), "{way:?}: with no reopen, a wrong password: {}", refused.message);
    assert_eq!(server.logins.failures_from(LOOPBACK), 1, "{way:?}: a wrong password counted");
}

/// Verifies: [DESIGN] RULES.md D1427, D1413, D43. A Hello's login by
/// SCRAM-SHA-256 whose database, following, is deposed and opened again
/// in place between the server-first and the client's proof, a wrong
/// one, is rejected as a connection (SQLSTATE 08T02, SQLCODE -919), the
/// connection closed after. `ACROSS` in a row leave no failure counted
/// against the address, and the login after them, begun after the reopen,
/// is taken as ANN. With no reopen, the same wrong proof is refused as a
/// wrong password (28000), one failure counted. Regression test (R-TEST-7). A
/// login checked against the users of a database opened again meanwhile
/// was refused as a wrong password, and counted as a failure of its
/// address.
#[test]
fn rejected_across_reopens_by_hello() {
    rejected_across_reopens(Way::Hello);
}

/// Verifies: [DESIGN] RULES.md D1427, D189, D43. As
/// `rejected_across_reopens_by_hello`, by a ChangeUser of a connection
/// logged in first. The ChangeUser whose database is opened again in place
/// between its server-first and the proof is rejected (SQLSTATE 08T02),
/// the connection closed after, no failure counted. One begun after the
/// reopen is taken, Ready as ANN. With no reopen, a wrong proof is refused
/// as a wrong password (28000), one failure counted. Regression test
/// (R-TEST-7), as that one.
#[test]
fn rejected_across_reopens_by_change_user() {
    rejected_across_reopens(Way::ChangeUser);
}

/// Verifies: [DESIGN] RULES.md D1413, D189, D43. A ChangeUser whose proof
/// is accepted while its database, following, is being opened again in
/// place is rejected as a connection to make again (SQLSTATE 08T02), the
/// connection closed after. Its user is not looked up in a database that
/// does not hold its users yet. Regression test (R-TEST-7). The ChangeUser
/// looked its user up first, found none, and was taken, so its session
/// was never ended as its user was dropped.
#[test]
fn a_change_user_taken_while_the_database_is_opened_again_is_rejected() {
    let armed = Arc::new(AtomicBool::new(false));
    let ((begun, opening), (let_go, held)) = (mpsc::channel(), mpsc::channel());
    let holding = {
        let armed = Arc::clone(&armed);
        move |log| Box::new(Holding { log, armed, begun: Mutex::new(begun), let_go: Mutex::new(held) }) as Box<dyn LogStorage>
    };
    let (db, server) = following_by(holding, vec![Arc::new(Twice)]);
    let mut raw = server.raw();
    raw.0.set_read_timeout(Some(HELD)).unwrap();
    let capabilities = vec![CHANGE_USER.to_owned()];
    let hello = Request::Hello {
        version: VERSION,
        user: "X".into(),
        mechanism: "trust".into(),
        initial: vec![],
        capabilities,
        attributes: vec![],
        database: None,
        role: None,
    };
    raw.send(&hello);
    assert!(matches!(raw.receive(), Some(Reply::Ready { .. })), "logged in as X first");
    raw.send(&Request::ChangeUser { user: "ann".into(), mechanism: TWICE.into(), initial: vec![], role: None });
    assert!(matches!(raw.receive(), Some(Reply::Challenge(_))), "challenged");
    armed.store(true, Ordering::Release);
    let reopening = std::thread::spawn({
        let db = db.clone();
        move || reopened(&db)
    });
    opening.recv_timeout(HELD).unwrap();
    raw.send(&Request::Answer(vec![]));
    let reply = raw.receive();
    let_go.send(()).unwrap();
    reopening.join().unwrap();
    let Some(Reply::Error(rejected)) = reply else { panic!("taken while opened again: {reply:?}") };
    assert_eq!(state(&rejected), ("08T02", -919), "{}", rejected.message);
    assert!(raw.receive().is_none(), "closed after");
}

/// A sink of a database's events that deposes the database it is armed
/// with and opens it again in place, once, as a session passes a default
/// role over. A session does so as it is made, so the reopen falls after
/// a login's session is made and before its service is checked.
struct Reopening(Mutex<Option<Database>>);

impl Diagnostics for Reopening {
    fn event(&self, event: &Event) {
        if !matches!(event, Event::RolePassedOver { .. }) {
            return;
        }
        let armed = self.0.lock().unwrap().take();
        // On a thread of its own, off the server's task that made the
        // session, which waits for it.
        if let Some(db) = armed {
            std::thread::spawn(move || reopened(&db)).join().unwrap();
        }
    }
}

/// Logs in as B, trusted, the `way` given, its database opened again in
/// place as the login's session is made, as
/// `a_login_whose_session_was_made_before_a_reopen_is_rejected_by_hello`
/// says.
fn rejected_as_made(way: Way) {
    let (db, server) = following();
    db.set_diagnostics(Box::new(Reopening(Mutex::new(Some(db.clone()))))).unwrap();
    let mut raw = server.raw();
    raw.0.set_read_timeout(Some(HELD)).unwrap();
    let hello = |user: &str, capabilities: Vec<String>| Request::Hello {
        version: VERSION,
        user: user.into(),
        mechanism: "trust".into(),
        initial: vec![],
        capabilities,
        attributes: vec![],
        database: None,
        role: None,
    };
    match way {
        Way::Hello => raw.send(&hello("B", vec![])),
        Way::ChangeUser => {
            raw.send(&hello("X", vec![CHANGE_USER.to_owned()]));
            assert!(matches!(raw.receive(), Some(Reply::Ready { .. })), "logged in as X first");
            raw.send(&Request::ChangeUser { user: "B".into(), mechanism: "trust".into(), initial: vec![], role: None });
        }
    }
    let reply = raw.receive();
    let Some(Reply::Error(rejected)) = reply else { panic!("{way:?}: taken across the reopen: {reply:?}") };
    assert_eq!(state(&rejected), ("08T02", -919), "{way:?}: {}", rejected.message);
    assert!(rejected.message.contains("connect again"), "{}", rejected.message);
    assert!(raw.receive().is_none(), "{way:?}: closed after");
    let mut again = server.raw();
    again.0.set_read_timeout(Some(HELD)).unwrap();
    again.send(&hello("B", vec![]));
    let ready = std::iter::from_fn(|| again.receive()).find(|r| matches!(r, Reply::Ready { .. } | Reply::Error(_)));
    assert!(matches!(&ready, Some(Reply::Ready { authorization, .. }) if authorization == "B"), "{way:?}: after it, {ready:?}");
}

/// Verifies: [DESIGN] RULES.md D1427, D1413. A Hello's login, trusted,
/// whose database, following, is deposed and opened again in place after
/// its session is made and before the session's service is checked, is
/// rejected as a login to make again (SQLSTATE 08T02, SQLCODE -919), the
/// connection closed after. One made after it is taken. Regression test
/// (R-TEST-7). The session, of the service before the reopen, was refused
/// as a connection lost (08006), which a client does not take for a reopen
/// to wait out, so a member's login failed now and then as it installed
/// its group's state.
#[test]
fn a_login_whose_session_was_made_before_a_reopen_is_rejected_by_hello() {
    rejected_as_made(Way::Hello);
}

/// Verifies: [DESIGN] RULES.md D1427, D1413, D189. As
/// `a_login_whose_session_was_made_before_a_reopen_is_rejected_by_hello`,
/// by a ChangeUser of a connection logged in first, trusted, as X.
/// Regression test (R-TEST-7), as that one.
#[test]
fn a_login_whose_session_was_made_before_a_reopen_is_rejected_by_change_user() {
    rejected_as_made(Way::ChangeUser);
}

/// The Query of `VALUES 1`, its own transaction.
fn values() -> Request {
    Request::Query { sql: "VALUES 1".into(), ends: true, attributes: vec![], multi: false }
}

/// Verifies: [DESIGN] RULES.md D1413, D767. A session whose database,
/// following, is opened again in place while its connection's home waits
/// for its next request ends with its connection. That request is refused
/// as a connection lost (SQLSTATE 08006), and the connection is closed
/// after, whether the home or the connection's task reads it. Regression
/// test (R-TEST-7). The home ran it on the session of the database's
/// earlier service, and the connection stayed open, each statement after
/// failing alike.
#[test]
fn a_session_at_home_across_a_reopen_ends_its_connection() {
    let (db, server) = following();
    let mut raw = server.raw();
    raw.0.set_read_timeout(Some(HELD)).unwrap();
    raw.hello("X");
    raw.send(&values());
    // Its replies are read to its Complete, so its home waits for the next.
    let read = std::iter::from_fn(|| raw.receive()).take_while(|r| !matches!(r, Reply::Complete(_))).count();
    assert!(read > 0, "its rows came");
    reopened(&db);
    raw.send(&values());
    let Some(Reply::Error(lost)) = raw.receive() else { panic!("not refused") };
    assert_eq!(state(&lost).0, "08006", "{}", lost.message);
    let mut again = Vec::new();
    values().encode(&mut again);
    // Written to a connection the server may have closed already.
    let _ = raw.0.write_all(&again);
    assert!(raw.receive().is_none(), "closed after");
}
