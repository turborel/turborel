//! Long vectors read in parts spread over members (RULES.md D1508,
//! D1515, D1608). A member here is the database itself, serving each part
//! on a thread of its own over a link in memory, so each part is written
//! as a fragment, read back, run at the asking statement's snapshot, and
//! its rows sent back as over a group's links. Each member reads every
//! vector from out of line in its own files.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use turborel::db::{Database, Direct, Session};
use turborel::error::{Code, Result, SqlError};
use turborel::log::MemoryLog;
use turborel::parts::{Member, PartLink, Spreader};

use super::{got, text};
use crate::common::exec;

/// The dimensions of the column, and its rows.
const DIMS: u32 = 768;
const ROWS: u64 = 400;

/// One end of a link in memory.
struct End {
    out: Sender<Vec<u8>>,
    from: Mutex<Receiver<Vec<u8>>>,
}

/// The error of a link closed.
fn closed() -> SqlError {
    SqlError::new(Code::Connection, "[TOOL] the link in memory is closed")
}

impl PartLink for End {
    fn send(&self, message: Vec<u8>) -> Result<()> {
        self.out.send(message).map_err(|_| closed())
    }

    fn recv(&self, wait: Duration) -> Result<Option<Vec<u8>>> {
        match self.from.lock().unwrap().recv_timeout(wait) {
            Ok(message) => Ok(Some(message)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(closed()),
        }
    }
}

/// Two members that are the database itself, each part served on a thread
/// of its own.
struct Loopback {
    db: Mutex<Option<Database>>,
    served: Mutex<Vec<JoinHandle<()>>>,
}

impl Loopback {
    /// Waits for every part served to end.
    fn joined(&self) {
        for served in std::mem::take(&mut *self.served.lock().unwrap()) {
            served.join().unwrap();
        }
    }
}

impl Spreader for Loopback {
    fn members(&self) -> Vec<Member> {
        vec![Member { id: 1, threads: None }, Member { id: 2, threads: None }]
    }

    fn open(&self, _: Member) -> Result<Box<dyn PartLink>> {
        let ((to_member, at_member), (to_here, here)) = (mpsc::channel(), mpsc::channel());
        let serving: Arc<dyn PartLink> = Arc::new(End { out: to_here, from: Mutex::new(at_member) });
        let db = self.db.lock().unwrap().clone().ok_or_else(closed)?;
        let served = std::thread::Builder::new()
            .name("loopback-member".to_owned())
            .spawn(move || {
                if let Err(e) = db.serve_part(&serving, Duration::ZERO) {
                    assert_eq!(e.code, Code::Connection, "{e:?}");
                }
            })
            .map_err(|_| closed())?;
        self.served.lock().unwrap().push(served);
        Ok(Box::new(End { out: to_member, from: Mutex::new(here) }))
    }
}

/// What EXPLAIN ANALYZE of `sql` shows.
fn analyzed(s: &Session, sql: &str) -> String {
    let mut lines = Vec::new();
    if let Ok(Direct::Rows(mut c)) = s.direct(&format!("EXPLAIN ANALYZE {sql}")) {
        while let Ok(Some(r)) = c.fetch() {
            lines.push(r.iter().map(ToString::to_string).collect::<String>());
        }
    }
    drop(s.rollback());
    lines.join("\n")
}

/// Verifies: [EXTENSION] RULES.md D1508, D1515, D1608. A table of
/// VECTOR(768, FLOAT32), each vector out of line, is read in parts spread
/// over two members. Queries of its vectors' text, of set functions over
/// them, and of the vectors themselves give what they give read alone, as
/// a table of no vector does, and members give back each one's morsels,
/// none read here again.
///
/// Regression (RULES.md R-TEST-7). A member's rows holding a vector were
/// refused as they came back, its type's kind unknown, so every morsel it
/// held was read here again.
#[test]
fn long_vectors_are_read_in_parts_spread_over_members_d1608() {
    let db = Database::new();
    db.set_log(Arc::new(MemoryLog::new())).unwrap();
    db.schema(&format!("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER, V VECTOR({DIMS}, FLOAT32)) CREATE TABLE U (K INTEGER)"))
        .unwrap();
    let a = db.session("A");
    for k in 0..ROWS {
        a.run(&format!("INSERT INTO T VALUES ({k}, '{}')", text(DIMS, k))).unwrap();
        a.run(&format!("INSERT INTO U VALUES ({k})")).unwrap();
    }
    a.commit().unwrap();
    let loopback = Arc::new(Loopback { db: Mutex::new(Some(db.clone())), served: Mutex::default() });
    db.set_spreader(Some(Arc::clone(&loopback) as Arc<dyn Spreader>)).unwrap();
    let spread = db.session("A");
    for set in [
        "SET EXECUTOR.MORSEL_ROWS = 4",
        "SET EXECUTOR.PARALLEL_MIN_ROWS = 0",
        "SET EXECUTOR.DEGREE = 2",
        "SET EXECUTOR.SPREAD_MORSEL_COST = 0",
        "SET EXECUTOR.SPREAD_MEMBERS = 2",
    ] {
        exec(&spread, set).unwrap();
    }
    let queries = [
        "SELECT K FROM U WHERE MOD(K, 10) = 0 ORDER BY K",
        "SELECT K, FROM_VECTOR(V) FROM T WHERE MOD(K, 10) = 0 ORDER BY K",
        "SELECT COUNT(V), SUM(VECTOR_DIMENSION_COUNT(V)), MAX(CHAR_LENGTH(FROM_VECTOR(V))) FROM T WHERE MOD(K, 10) = 0",
        "SELECT K, V FROM T WHERE MOD(K, 10) = 0 ORDER BY K",
    ];
    for sql in queries {
        let alone = got(&a, sql);
        assert_eq!(alone.len(), if sql.contains("COUNT") { 1 } else { 40 }, "{sql}");
        assert_eq!(got(&spread, sql), alone, "{sql}");
        loopback.joined();
        let shown = analyzed(&spread, sql);
        loopback.joined();
        assert!(shown.contains("morsels on members=") && !shown.contains("rerun here"), "{sql}\n{shown}");
    }
    db.set_spreader(None).unwrap();
    *loopback.db.lock().unwrap() = None;
}
