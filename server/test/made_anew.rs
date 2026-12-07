//! Logins to a member made anew (RULES.md D4200). A member whose directory
//! is marked made again opens a new empty database and awaits its group's
//! state. Until the state is installed, its server refuses every login,
//! by a password or trusted, as a connection to make again (SQLSTATE
//! 08T02), never as a wrong password (28000), and counts no failure
//! against the address. Installed, the same login is taken, and a member
//! opened again in place after answers as it did before. A member started
//! again before its state arrives refuses logins alike (RULES.md D4201).

use std::net::{IpAddr, Ipv4Addr};
use std::num::NonZeroU32;
use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, OpenOptions, Standby};
use turborel::disk::io::{FileSystem, OpenMode};
use turborel::disk::memory::MemoryFileSystem;
use turborel::files::REMADE;
use turborel::value::Value;
use turborel_protocol::scram::Client;
use turborel_protocol::{Reply, Request, VERSION};
use turborel_server::password::Pbkdf2;
use turborel_server::scram::{MECHANISM, Scram};
use turborel_server::settings::{self, SCRAM_WITHOUT_TLS};

use crate::common::{Running, start_with, state};

/// The member's directory.
const DIR: &str = "/db";

/// Where the tests' clients connect from, as the server counts failed
/// logins.
const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

/// The group's state, a database of `fs` holding the user ANN, password
/// "ann's", checkpointed so its export holds the user.
fn group(fs: &Arc<dyn FileSystem>, made: &Pbkdf2) -> Database {
    let db = Database::new();
    db.open_files(fs, Path::new("/group"), &OpenOptions::default()).unwrap();
    db.create_user("ANN", made.make("ann's").unwrap().as_bytes()).unwrap();
    db.checkpoint().unwrap();
    db
}

/// A server of a member's database of `fs`, made anew to follow in a
/// directory marked made again, which proves passwords by SCRAM-SHA-256
/// over plain TCP.
fn member(fs: &Arc<dyn FileSystem>, made: &Pbkdf2) -> (Database, Running) {
    fs.create_dir_all(Path::new(DIR)).unwrap();
    fs.open(&Path::new(DIR).join(REMADE), OpenMode::CreateNew).unwrap();
    started(fs, made)
}

/// A server, as `member` makes it, of the member's database opened to
/// follow from what `fs` holds, as its node starts.
fn started(fs: &Arc<dyn FileSystem>, made: &Pbkdf2) -> (Database, Running) {
    let db = Database::new();
    db.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into())).unwrap();
    // Set before it follows, as it then takes no change (RULES.md D57).
    settings::declare(&db).unwrap();
    db.set_setting(SCRAM_WITHOUT_TLS, &Value::Char("ON".into())).unwrap();
    db.open_following(fs, Path::new(DIR), &OpenOptions::default()).unwrap();
    assert!(fs.exists(&Path::new(DIR).join(REMADE)).unwrap(), "made anew, the mark kept while it holds no record");
    let scram = Scram::new(db.clone(), made).unwrap();
    let server = start_with(&db, &[], vec![Arc::new(scram)]);
    (db, server)
}

/// The Hello of `user` by `mechanism`, its first bytes `initial`.
fn hello(user: &str, mechanism: &str, initial: Vec<u8>) -> Request {
    let (user, mechanism) = (user.to_owned(), mechanism.to_owned());
    Request::Hello { version: VERSION, user, mechanism, initial, capabilities: vec![], attributes: vec![], database: None, role: None }
}

/// The reply that ends a login to `server` as ANN by SCRAM-SHA-256 with
/// `password`: its Ready, or the Error that refused it.
fn logged_in(server: &Running, password: &str) -> Reply {
    let mut client = Client::new("", password);
    let mut raw = server.raw();
    raw.send(&hello("ann", MECHANISM, client.first("abcdefgh")));
    let server_first = match raw.receive() {
        Some(Reply::Challenge(server_first)) => server_first,
        other => return other.unwrap(),
    };
    raw.send(&Request::Answer(client.answer(&server_first).unwrap()));
    let server_final = match raw.receive() {
        Some(Reply::Challenge(server_final)) => server_final,
        other => return other.unwrap(),
    };
    client.verify(&server_final).unwrap();
    raw.send(&Request::Answer(vec![]));
    raw.receive().unwrap()
}

/// The reply to a trusted Hello of X to `server`.
fn trusted(server: &Running) -> Reply {
    let mut raw = server.raw();
    raw.send(&hello("X", "trust", vec![]));
    raw.receive().unwrap()
}

/// Whether `reply` refuses a login as one to make again, as the member
/// awaits its group's state.
fn awaiting(reply: &Reply) -> bool {
    let Reply::Error(refused) = reply else { panic!("taken: {reply:?}") };
    assert_eq!(state(refused), ("08T02", -919), "{}", refused.message);
    refused.message.contains("awaits its group's state")
}

/// Verifies: [DESIGN] RULES.md D4200, D3620, D2918, D43. A member made
/// anew in a directory marked made again, its state transfer held back,
/// refuses a valid login by SCRAM-SHA-256 as a connection to make again
/// (SQLSTATE 08T02, SQLCODE -919), never as a wrong password (28000),
/// saying it awaits its group's state, and a trusted login alike. No
/// failure is counted against the address. Once the group's state is
/// installed, the same login is taken as ANN. Regression test (R-TEST-7):
/// the login was checked against the member's empty database and refused
/// as a wrong password, which clients take as final.
#[test]
fn a_member_made_anew_refuses_logins_until_its_state_is_installed() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let made = Pbkdf2::new(NonZeroU32::new(4096).unwrap());
    let source = group(&fs, &made);
    let (db, server) = member(&fs, &made);
    assert!(awaiting(&logged_in(&server, "ann's")), "a valid login");
    assert!(awaiting(&trusted(&server)), "a trusted login");
    assert_eq!(server.logins.failures_from(LOOPBACK), 0, "no failure counted");
    Standby::import(&db, source.export().unwrap()).unwrap();
    let ready = logged_in(&server, "ann's");
    assert!(matches!(&ready, Reply::Ready { authorization, .. } if authorization == "ANN"), "taken once installed: {ready:?}");
    assert!(matches!(trusted(&server), Reply::Ready { .. }), "trusted, taken once installed");
}

/// Verifies: [DESIGN] RULES.md D4200, D1413, D43. A member that installed
/// its group's state, then deposed and opened again in place, answers as
/// it did before. A valid login is taken as ANN, and a wrong password is
/// refused as one (SQLSTATE 28000), one failure counted.
#[test]
fn a_member_opened_again_in_place_answers_as_before() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let made = Pbkdf2::new(NonZeroU32::new(4096).unwrap());
    let source = group(&fs, &made);
    let (db, server) = member(&fs, &made);
    Standby::import(&db, source.export().unwrap()).unwrap();
    db.depose().unwrap();
    db.reopen().unwrap();
    let ready = logged_in(&server, "ann's");
    assert!(matches!(&ready, Reply::Ready { authorization, .. } if authorization == "ANN"), "taken: {ready:?}");
    let Reply::Error(refused) = logged_in(&server, "bob's") else { panic!("a wrong password taken") };
    assert_eq!(state(&refused), ("28000", -919), "{}", refused.message);
    assert_eq!(server.logins.failures_from(LOOPBACK), 1, "a wrong password counted");
}

/// Verifies: [DESIGN] RULES.md D4201, D4200, D2918, R-TEST-7. A member
/// made anew whose node stops and starts again before its state transfer
/// arrives refuses a valid login by SCRAM-SHA-256 as a connection to make
/// again (SQLSTATE 08T02), never as a wrong password (28000), with no
/// failure counted. Once the state is installed the same login is taken
/// as ANN and a wrong password is refused as one. Regression test: the
/// member started again found its empty catalog with no mark beside it,
/// took the login on it and refused a valid user as a wrong password.
#[test]
fn a_member_made_anew_started_again_refuses_logins_until_its_state_is_installed() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let made = Pbkdf2::new(NonZeroU32::new(4096).unwrap());
    let source = group(&fs, &made);
    let (before, stopped) = member(&fs, &made);
    drop(stopped);
    before.close().unwrap();
    let (db, server) = started(&fs, &made);
    assert!(awaiting(&logged_in(&server, "ann's")), "a valid login after the start");
    assert_eq!(server.logins.failures_from(LOOPBACK), 0, "no failure counted");
    Standby::import(&db, source.export().unwrap()).unwrap();
    assert!(!fs.exists(&Path::new(DIR).join(REMADE)).unwrap(), "the mark taken out once installed");
    let ready = logged_in(&server, "ann's");
    assert!(matches!(&ready, Reply::Ready { authorization, .. } if authorization == "ANN"), "taken once installed: {ready:?}");
    let Reply::Error(refused) = logged_in(&server, "bob's") else { panic!("a wrong password taken") };
    assert_eq!(state(&refused), ("28000", -919), "{}", refused.message);
}
