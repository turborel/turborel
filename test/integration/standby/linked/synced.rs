//! The changes of a graph's links made outside any transaction, synced
//! (RULES.md D1584). A run of a whole graph after its build and what
//! maintenance changes of it are followed by no commit, so they are
//! synced as they are logged. A member of a group is sent only what is
//! synced, and a part asked of it waits for the log through its end.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use turborel::db::Database;
use turborel::error::Result;
use turborel::log::{Log, LogCapabilities, Lsn, MemoryLog, Records};
use turborel::threads::JobPolicy;

use super::{METHODS, insert, on_threads};

/// A durable log in memory that keeps the last position a sync reached.
#[derive(Default)]
struct Synced {
    log: MemoryLog,
    through: AtomicU64,
}

impl Synced {
    /// Whether every record appended is synced.
    fn all_synced(&self) -> bool {
        self.through.load(Ordering::SeqCst) == self.log.end().0.saturating_sub(1)
    }
}

impl Log for Synced {
    fn capabilities(&self) -> LogCapabilities {
        LogCapabilities { durable: true }
    }
    fn append(&self, record: &[u8]) -> Result<Lsn> {
        self.log.append(record)
    }
    fn sync(&self, through: Lsn) -> Result<()> {
        self.through.fetch_max(through.0, Ordering::SeqCst);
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

/// Verifies: [DESIGN] RULES.md D1584. Of each graph method, the run of
/// the whole graph a build logs after its definition is synced with no
/// commit after it. Of DiskANN, half its rows deleted, what maintenance
/// changes of the graph is logged and synced too.
#[test]
fn a_graph_changed_outside_a_transaction_is_synced() {
    for method in METHODS {
        let db = Database::new();
        let log = Arc::new(Synced::default());
        db.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
        db.set_job_policy(JobPolicy::Manual).unwrap();
        on_threads(&db, 1);
        db.schema("CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (N INTEGER, V VECTOR(8, FLOAT32))").unwrap();
        let s = db.session("S");
        insert(&s, (0, 1_000));
        let before = log.end();
        s.run(&format!("CREATE INDEX T_V ON T (V) USING {method}")).unwrap();
        assert!(log.end() > before, "{method}: its build logs its graph");
        assert!(log.all_synced(), "{method}: the run of its whole graph is synced");
        s.run("DELETE FROM T WHERE N < 500").unwrap();
        s.commit().unwrap();
        let committed = log.end();
        db.maintain().unwrap();
        if method == "diskann" {
            assert!(log.end() > committed, "{method}: its maintenance logs what it changed");
        }
        assert!(log.all_synced(), "{method}: what maintenance changed is synced");
    }
}
