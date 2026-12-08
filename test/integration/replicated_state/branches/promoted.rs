//! \[EXTENSION\] A standby promoted with a branch prepared (RULES.md D4304,
//! D4210). It takes changes again to keep the branch again, and serves no
//! statement until the branch holds its locks. The log it is promoted to
//! tries a write of another session as the branch's prepare record is
//! appended to it, which is while the branch is being kept again.

use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use turborel::db::{Database, Standby};
use turborel::disk::io::Durability;
use turborel::error::{Code, Result};
use turborel::log::{Log, LogCapabilities, Lsn, MemoryLog, Records};

use crate::common::{exec, rows};

/// The kind byte of a prepare record, after the version byte.
const PREPARED: u8 = 37;

/// What a probe runs, once.
type Probe = Box<dyn FnOnce() + Send>;

/// A log in memory that runs `probe` as the first prepare record is
/// appended to it.
#[derive(Default)]
struct Probing {
    log: MemoryLog,
    probe: Mutex<Option<Probe>>,
}

impl Log for Probing {
    fn capabilities(&self) -> LogCapabilities {
        LogCapabilities { durable: true }
    }
    fn set_durability(&self, durability: Durability) {
        self.log.set_durability(durability);
    }
    fn append(&self, record: &[u8]) -> Result<Lsn> {
        if record.get(1) == Some(&PREPARED) {
            let probe = self.probe.lock().unwrap().take();
            if let Some(probe) = probe {
                probe();
            }
        }
        self.log.append(record)
    }
    fn sync(&self, through: Lsn) -> Result<()> {
        self.log.sync(through)
    }
    fn read_from(&self, from: Lsn) -> Records<'_> {
        self.log.read_from(from)
    }
    fn truncate_before(&self, before: Lsn) -> Result<()> {
        self.log.truncate_before(before)
    }
    fn end(&self) -> Lsn {
        self.log.end()
    }
    fn bytes_between(&self, from: Lsn, to: Lsn) -> u64 {
        self.log.bytes_between(from, to)
    }
}

/// Verifies: [EXTENSION] RULES.md D4304, D4210. A session of a standby
/// being promoted that writes, even a row the branch does not hold, while
/// the standby keeps its branch again is refused as the database is being
/// opened, and once promoted it writes.
/// The branch is kept again with its row. Regression test (R-TEST-7):
/// the standby took changes again before it kept its branches again, so
/// a session could take a row the branch held, and keeping the branch
/// again was refused.
#[test]
fn a_standby_being_promoted_serves_no_statement_until_its_branches_are_kept_again() {
    let log = Arc::new(MemoryLog::new());
    let primary = Database::new();
    primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    primary.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").unwrap();
    let s = primary.session("APP");
    exec(&s, "INSERT INTO T VALUES (1, 10), (2, 20)").unwrap();
    s.commit().unwrap();
    exec(&s, "UPDATE T SET V = 11 WHERE K = 1").unwrap();
    s.prepare_branch(b"kept", 5, &[]).unwrap();
    let standby = Database::new();
    standby.set_log(Arc::new(MemoryLog::new())).unwrap();
    Standby::replay(&standby, &mut log.read_from(Lsn(0))).unwrap();
    let probing = Arc::new(Probing::default());
    let (tried, told) = mpsc::channel();
    let writer = standby.clone();
    *probing.probe.lock().unwrap() = Some(Box::new(move || {
        let (wrote, written) = mpsc::channel();
        thread::spawn(move || {
            let s = writer.session("APP");
            wrote.send(exec(&s, "UPDATE T SET V = 21 WHERE K = 2").map(|_| ())).unwrap();
            drop(s.rollback());
        });
        tried.send(written.recv_timeout(Duration::from_secs(20)).ok()).unwrap();
    }));
    standby.promote(Arc::clone(&probing) as Arc<dyn Log>).unwrap();
    assert_eq!(told.recv().unwrap(), Some(Err(Code::Connection)), "refused as being opened");
    assert_eq!(standby.prepared_branches().len(), 1, "the branch is kept again");
    // The branch kept again counts as having read the whole of T, so a
    // write of T commits once the branch has ended.
    standby.commit_branch(b"kept", 6).unwrap();
    let s = standby.session("APP");
    exec(&s, "UPDATE T SET V = 22 WHERE K = 2").unwrap();
    s.commit().unwrap();
    assert_eq!(rows(&standby.session("APP"), "SELECT K, V FROM T ORDER BY K").unwrap(), ["1,11", "2,22"]);
}
