//! Logins across a reopen (RULES.md D1427). A database following its
//! primary's log may be opened again in place while a login's exchange
//! runs, between its first message and its last. It then rejects the
//! login as a connection to make again (SQLSTATE 08004). It never refuses
//! it as a wrong password (28000), and counts no failure against its
//! address. A login begun after the reopen is taken. A Hello's login and a
//! ChangeUser's are tested alike, each driven message by message, so the
//! reopen falls where the test puts it.

use std::num::NonZeroU32;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use turborel::db::{Database, LogStorage, OpenOptions, OpenedLog, Standby, StorePlace};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::Result;
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::value::Value;
use turborel_protocol::capability::CHANGE_USER;
use turborel_protocol::scram::Client;
use turborel_protocol::{Reply, Request, VERSION};
use turborel_server::logins::FIRST_DELAY;
use turborel_server::password::Pbkdf2;
use turborel_server::scram::{MECHANISM, Scram};
use turborel_server::settings::{self, SCRAM_WITHOUT_TLS};
use turborel_test_support::server::Raw;

use crate::common::{Running, start_with, state};

/// The directory of the following database.
const DIR: &str = "/db";

/// The logins in a row `rejected_across_reopens` has rejected before the
/// one it takes. Were they counted as failures, that one would wait
/// `FIRST_DELAY` doubled `ACROSS - 1` times for its turn.
const ACROSS: u32 = 5;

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

/// A server of a database following a primary's log, given its records,
/// which make the user ANN, password "ann's", proved by SCRAM-SHA-256
/// over plain TCP. It is checkpointed, so opened again in place it holds
/// ANN still.
fn following() -> (Database, Running) {
    let log = Arc::new(MemoryLog::new());
    let primary = Database::new();
    primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    let made = Pbkdf2::new(NonZeroU32::new(4096).unwrap());
    primary.create_user("ANN", made.make("ann's").unwrap().as_bytes()).unwrap();
    let db = Database::new();
    db.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into())).unwrap();
    // Set before it follows, as it then takes no change (RULES.md D57).
    settings::declare(&db).unwrap();
    db.set_setting(SCRAM_WITHOUT_TLS, &Value::Char("ON".into())).unwrap();
    db.set_log_storage(Box::new(Given(Arc::clone(&log)))).unwrap();
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let holds = db.open_following(&fs, Path::new(DIR), &OpenOptions::default()).unwrap();
    let records: Vec<_> = log.read_from(Lsn(holds.0 + 1_u64)).collect();
    Standby::replay(&db, &mut records.into_iter()).unwrap();
    db.checkpoint().unwrap();
    let scram = Scram::new(db.clone(), &made).unwrap();
    let server = start_with(&db, &[], vec![Arc::new(scram)]);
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
/// `client` making its first message. It returns the connection, the
/// server-first, and how long the server took to send it, an address's
/// wait for its turn after failed logins among it.
fn begun(server: &Running, way: Way, client: &mut Client) -> (Raw, Vec<u8>, Duration) {
    let began = Instant::now();
    let mut raw = server.raw();
    let initial = client.first("abcdefgh");
    let (user, mechanism) = ("ann".to_owned(), MECHANISM.to_owned());
    match way {
        Way::Hello => {
            raw.send(&Request::Hello { version: VERSION, user, mechanism, initial, capabilities: vec![], attributes: vec![] });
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
            };
            raw.send(&hello);
            assert!(matches!(raw.receive(), Some(Reply::Ready { .. })), "logged in as X first");
            raw.send(&Request::ChangeUser { user, mechanism, initial });
        }
    }
    let server_first = match raw.receive() {
        Some(Reply::Challenge(server_first)) => server_first,
        other => panic!("{way:?}: no server-first, but {other:?}"),
    };
    (raw, server_first, began.elapsed())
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
        let (mut raw, server_first, _) = begun(&server, way, &mut wrong);
        reopened(&db);
        let Some(Reply::Error(rejected)) = answered(&mut raw, &mut wrong, &server_first) else { panic!("{n}: not rejected") };
        assert_eq!(state(&rejected), ("08004", -919), "{way:?} {n}: {}", rejected.message);
        assert!(rejected.message.contains("connect again"), "{}", rejected.message);
        assert!(raw.receive().is_none(), "closed after");
    }
    let mut right = Client::new("", "ann's");
    let (mut raw, server_first, took) = begun(&server, way, &mut right);
    let counted = FIRST_DELAY.saturating_mul(1 << (ACROSS - 1));
    assert!(took < counted, "{way:?}: waited {took:?}, as after failures counted");
    let Some(Reply::Challenge(server_final)) = answered(&mut raw, &mut right, &server_first) else { panic!("no server-final") };
    right.verify(&server_final).unwrap();
    raw.send(&Request::Answer(vec![]));
    let Some(Reply::Ready { authorization, .. }) = raw.receive() else { panic!("{way:?}: not taken after the reopen") };
    assert_eq!(authorization, "ANN");
    let mut wrong = Client::new("", "bob's");
    let (mut raw, server_first, _) = begun(&server, way, &mut wrong);
    let Some(Reply::Error(refused)) = answered(&mut raw, &mut wrong, &server_first) else { panic!("not refused") };
    assert_eq!(state(&refused), ("28000", -919), "{way:?}: with no reopen, a wrong password: {}", refused.message);
}

/// Verifies: [DESIGN] RULES.md D1427, D1413, D43. A Hello's login by
/// SCRAM-SHA-256 whose database, following, is deposed and opened again
/// in place between the server-first and the client's proof, a wrong
/// one, is rejected as a connection (SQLSTATE 08004, SQLCODE -919), the
/// connection closed after. `ACROSS` in a row count no failure against the
/// address, so the login after them waits for no turn. Begun after the
/// reopen, it is taken as ANN. With no reopen, the same wrong proof is
/// refused as a wrong password (28000). Regression test (R-TEST-7). A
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
/// between its server-first and the proof is rejected (SQLSTATE 08004),
/// the connection closed after, no failure counted. One begun after the
/// reopen is taken, Ready as ANN. With no reopen, a wrong proof is refused
/// as a wrong password (28000). Regression test (R-TEST-7), as that one.
#[test]
fn rejected_across_reopens_by_change_user() {
    rejected_across_reopens(Way::ChangeUser);
}
