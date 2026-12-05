//! \[EXTENSION\] Branches of transactions over ranges served by a range's
//! writer over a link (RULES.md D3788). The test plays the node running
//! the transaction, sending a branch's messages over a link of channels,
//! as the server's range link would carry them.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use turborel::ast::IsolationLevel;
use turborel::db::Database;
use turborel::error::{Code, Result, SqlError};
use turborel::log::MemoryLog;
use turborel::span::wire::{Change, Message, Open};
use turborel::span::{BranchLink, RangeMap, Ranger};
use turborel::value::types::TypeRegistry;
use turborel::value::{Decimal, Value};

use crate::common::{exec, rows};

/// One end of a link of channels.
struct End {
    out: Mutex<mpsc::Sender<Vec<u8>>>,
    heard: Mutex<mpsc::Receiver<Vec<u8>>>,
}

/// The error of a link lost.
fn lost() -> SqlError {
    SqlError::new(Code::Connection, "the link closed")
}

impl BranchLink for End {
    fn send(&self, message: Vec<u8>) -> Result<()> {
        self.out.lock().unwrap().send(message).map_err(|_| lost())
    }

    fn recv(&self, wait: Duration) -> Result<Option<Vec<u8>>> {
        match self.heard.lock().unwrap().recv_timeout(wait) {
            Ok(message) => Ok(Some(message)),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(lost()),
        }
    }
}

/// The two ends of a link.
fn link() -> (End, End) {
    let (to_b, from_a) = mpsc::channel();
    let (to_a, from_b) = mpsc::channel();
    (End { out: Mutex::new(to_b), heard: Mutex::new(from_b) }, End { out: Mutex::new(to_a), heard: Mutex::new(from_a) })
}

/// A ranger of one range whose clock counts.
#[derive(Default)]
struct Counting(AtomicU64);

impl Ranger for Counting {
    fn own(&self) -> u64 {
        1
    }

    fn map(&self) -> Arc<RangeMap> {
        Arc::new(RangeMap::default())
    }

    fn open(&self, _range: u64) -> Result<Box<dyn BranchLink>> {
        Err(lost())
    }

    fn now(&self) -> u64 {
        self.0.fetch_add(1, Ordering::SeqCst).saturating_add(1)
    }

    fn saw(&self, at: u64) {
        self.0.fetch_max(at, Ordering::SeqCst);
    }
}

fn int(n: i128) -> Value {
    Value::Exact(Decimal::new(n, 0))
}

/// The node's end of a branch served by `db` on a thread, the thread, and
/// the writer's clock.
struct Branch {
    end: End,
    served: thread::JoinHandle<Result<()>>,
    clock: Arc<Counting>,
}

impl Branch {
    /// A branch of `db` opened as `auth` at `level`, its clock seen at 100.
    fn open(db: &Database, auth: &str, level: IsolationLevel) -> (Branch, Message) {
        let (end, far) = link();
        let clock = Arc::new(Counting::default());
        let (db, ranger) = (db.clone(), Arc::clone(&clock));
        let served = thread::spawn(move || db.serve_branch(&far, &*ranger));
        let branch = Branch { end, served, clock };
        let open = Open { name: b"tx".to_vec(), auth: auth.into(), role: None, level, seen: 100 };
        let first = branch.asked(&Message::Open(open));
        (branch, first)
    }

    /// The next answer, within 30 seconds.
    fn answer(&self) -> Message {
        let bytes = self.end.recv(Duration::from_secs(30)).unwrap().expect("an answer");
        Message::decode(&bytes, &TypeRegistry::default()).unwrap()
    }

    /// Sends `message` and gives its answer.
    fn asked(&self, message: &Message) -> Message {
        self.end.send(message.encode()).unwrap();
        self.answer()
    }

    /// The rows a get or a scan sends, until its done, which must count them.
    fn rows(&self, message: &Message) -> Vec<String> {
        self.end.send(message.encode()).unwrap();
        let mut got = Vec::new();
        loop {
            match self.answer() {
                Message::Rows(rows) => got.extend(rows.iter().map(|r| r.iter().map(ToString::to_string).collect::<Vec<_>>().join(","))),
                Message::Done(count) => {
                    assert_eq!(count, u64::try_from(got.len()).unwrap());
                    return got;
                }
                other => panic!("not rows: {other:?}"),
            }
        }
    }
}

/// A database with schema APP and T (K, V) keyed by K, rows 1 and 2.
fn database() -> Database {
    let db = Database::new();
    db.set_log(Arc::new(MemoryLog::new())).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").unwrap();
    let s = db.session("APP");
    exec(&s, "INSERT INTO T VALUES (1, 10), (2, 20)").unwrap();
    s.commit().unwrap();
    db
}

/// T's rows as a new session reads them.
fn table(db: &Database) -> Vec<String> {
    rows(&db.session("APP"), "SELECT K, V FROM T ORDER BY K").unwrap()
}

/// Whether `message` is a failure of `code`.
fn failed_with(message: &Message, code: Code) -> bool {
    matches!(message, Message::Failed(e) if e.code == code)
}

/// Verifies: [EXTENSION] RULES.md D3788. A branch served over a link
/// inserts, changes and deletes rows by their primary keys, a key it finds
/// no row of changing none, and gets rows by key, its own changes among
/// them. A statement undone after its mark cancels what it did since, and
/// the rest stands. A key taken is refused, SQLCODE -201, and the branch
/// goes on. Nothing shows until its commit, and then all of it does.
#[test]
fn a_branch_writes_reads_undoes_and_commits_over_its_link() {
    let db = database();
    let t = turborel::catalog::QualifiedName { auth: "APP".into(), ident: "T".into() };
    let (branch, opened) = Branch::open(&db, "APP", IsolationLevel::Serializable);
    assert!(matches!(opened, Message::Opened), "{opened:?}");
    assert!(branch.clock.0.load(Ordering::SeqCst) >= 100, "the writer's clock moved past what the node saw");
    let changes = vec![
        Change::Insert(vec![int(3), int(30)]),
        Change::Update(vec![int(1)], vec![int(1), int(11)]),
        Change::Delete(vec![int(2)]),
        Change::Delete(vec![int(9)]),
    ];
    assert!(matches!(branch.asked(&Message::Write(t.clone(), changes)), Message::Done(3)), "three rows changed");
    assert_eq!(branch.rows(&Message::Get(t.clone(), vec![vec![int(1)], vec![int(2)], vec![int(3)]])), ["1,11", "3,30"]);
    let taken = branch.asked(&Message::Write(t.clone(), vec![Change::Insert(vec![int(1), int(0)])]));
    assert!(failed_with(&taken, Code::Constraint), "{taken:?}");
    branch.end.send(Message::Mark.encode()).unwrap();
    assert!(matches!(branch.asked(&Message::Write(t.clone(), vec![Change::Insert(vec![int(4), int(40)])])), Message::Done(1)));
    assert!(matches!(branch.asked(&Message::Undo), Message::Done(0)));
    assert_eq!(branch.rows(&Message::Get(t.clone(), vec![vec![int(4)], vec![int(3)]])), ["3,30"], "the statement undone, the rest kept");
    assert_eq!(table(&db), ["1,10", "2,20"], "nothing shows before the commit");
    assert!(matches!(branch.asked(&Message::Commit(0)), Message::Done(0)));
    branch.served.join().unwrap().unwrap();
    assert_eq!(table(&db), ["1,11", "3,30"]);
}

/// Verifies: [EXTENSION] RULES.md D3788, D3776, D3779. A branch prepared
/// over its link answers with its writer's clock reading, later than any
/// the node sent, and waits on the link for its decision, its changes not
/// shown. Told to commit at a global timestamp it commits, and the
/// database notes that timestamp. A branch whose link closes before it
/// prepared is rolled back, and the row it wrote is never seen.
#[test]
fn a_branch_prepares_and_commits_at_its_decision_and_a_lost_one_rolls_back() {
    let db = database();
    let t = turborel::catalog::QualifiedName { auth: "APP".into(), ident: "T".into() };
    let (branch, _) = Branch::open(&db, "APP", IsolationLevel::Serializable);
    assert!(matches!(branch.asked(&Message::Write(t.clone(), vec![Change::Insert(vec![int(5), int(50)])])), Message::Done(1)));
    let Message::Prepared(time) = branch.asked(&Message::Prepare(500)) else { panic!("not prepared") };
    assert!(time > 500, "{time}");
    assert_eq!(db.prepared_branches().len(), 1);
    assert_eq!(table(&db), ["1,10", "2,20"]);
    assert!(matches!(branch.asked(&Message::Commit(time + 3)), Message::Done(0)));
    branch.served.join().unwrap().unwrap();
    assert_eq!(table(&db), ["1,10", "2,20", "5,50"]);
    assert_eq!(db.greatest_global(), time + 3);

    let (lost, _) = Branch::open(&db, "APP", IsolationLevel::ReadCommitted);
    assert!(matches!(lost.asked(&Message::Write(t, vec![Change::Insert(vec![int(6), int(60)])])), Message::Done(1)));
    let Branch { end, served, .. } = lost;
    drop(end);
    served.join().unwrap().unwrap();
    assert_eq!(db.prepared_branches(), []);
    assert_eq!(table(&db), ["1,10", "2,20", "5,50"], "the branch lost rolled back");
}

/// Verifies: [EXTENSION] RULES.md D3788. A branch runs as the
/// authorization identifier it names, never as the writer. One with no
/// privilege on T is refused its get and its write, SQLCODE -104, and one
/// granted SELECT alone reads and is refused its write.
#[test]
fn a_branch_reads_and_writes_only_as_its_user_may() {
    let db = database();
    let t = turborel::catalog::QualifiedName { auth: "APP".into(), ident: "T".into() };
    let (stranger, _) = Branch::open(&db, "BOB", IsolationLevel::Serializable);
    assert!(failed_with(&stranger.asked(&Message::Get(t.clone(), vec![vec![int(1)]])), Code::Privilege));
    assert!(failed_with(&stranger.asked(&Message::Write(t.clone(), vec![Change::Delete(vec![int(1)])])), Code::Privilege));
    assert!(matches!(stranger.asked(&Message::Abort), Message::Done(0)));
    let owner = db.session("APP");
    exec(&owner, "GRANT SELECT ON T TO CAROL").unwrap();
    owner.commit().unwrap();
    let (reader, _) = Branch::open(&db, "CAROL", IsolationLevel::RepeatableRead);
    assert_eq!(reader.rows(&Message::Get(t.clone(), vec![vec![int(2)]])), ["2,20"]);
    assert!(failed_with(&reader.asked(&Message::Write(t, vec![Change::Delete(vec![int(2)])])), Code::Privilege));
    assert!(matches!(reader.asked(&Message::Commit(0)), Message::Done(0)));
    assert_eq!(table(&db), ["1,10", "2,20"]);
}
