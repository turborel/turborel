//! Unit tests of the work a replica's database does mending its vector
//! indexes as it opens through the records its group knows committed
//! (RULES.md D2750, D2753, D1413). The entries compared are counted
//! (`index/visited.rs`). A replica's full-text statistics as it follows
//! writes that retire documents are here too (RULES.md D3082).

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::db::{Database, LogStorage, OpenOptions, OpenedLog, Standby, StorePlace};
use crate::disk::io::FileSystem;
use crate::disk::memory::MemoryFileSystem;
use crate::error::Result;
use crate::log::{Log, LogCapabilities, Lsn, MemoryLog, Records};
use crate::value::{Decimal, Value};

/// The rows the primary commits after the replica's checkpoint, which the
/// replica replays and mends as it opens.
const TOUCHED: u32 = 2000;

/// A log its group knows committed through `committed`, as a replica's
/// driver tells the records its database was given.
struct Knowing {
    log: Arc<MemoryLog>,
    committed: AtomicU64,
}

impl Log for Knowing {
    fn capabilities(&self) -> LogCapabilities {
        self.log.capabilities()
    }
    fn append(&self, record: &[u8]) -> Result<Lsn> {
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
    fn committed(&self) -> Lsn {
        Lsn(self.committed.load(Ordering::SeqCst))
    }
}

/// A log storage giving one `Knowing` log.
struct Known(Arc<Knowing>);

impl LogStorage for Known {
    fn name(&self) -> &'static str {
        "known"
    }
    fn open(&self, _place: &StorePlace<'_>) -> Result<Option<OpenedLog>> {
        let log: Arc<dyn Log> = Arc::<Knowing>::clone(&self.0);
        Ok(Some(OpenedLog { log, cut: 0_u64 }))
    }
    fn exists(&self, _place: &StorePlace<'_>) -> Result<bool> {
        Ok(false)
    }
    fn create(&self, _place: &StorePlace<'_>) -> Result<Arc<dyn Log>> {
        let log: Arc<dyn Log> = Arc::<Knowing>::clone(&self.0);
        Ok(log)
    }
}

/// `n` as a setting's value.
fn number(n: i64) -> Value {
    Value::Exact(Decimal::new(i128::from(n), 0))
}

/// The log's last position.
fn last(log: &MemoryLog) -> Lsn {
    Lsn(log.end().0.saturating_sub(1))
}

/// Inserts the rows numbered `from` to `to` into T through `primary`,
/// committed, each of vector `[1, 2, 3, 4]` if `one`, else its own.
fn inserted(primary: &Database, (from, to): (u32, u32), one: bool) {
    let s = primary.session("APP");
    for start in (from..to).step_by(250) {
        let values: Vec<String> = (start..to.min(start.saturating_add(250)))
            .map(|n| format!("({n}, TO_VECTOR('[{}, 2, 3, 4]', 4, 'FLOAT32'))", if one { 1 } else { n }))
            .collect();
        s.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
        s.commit().unwrap();
    }
}

/// The index entries a replica's database compares as it opens after a
/// crash, of an index of `method` over `rows` rows its checkpoint holds,
/// through `TOUCHED` more its group knows committed after. It runs on this
/// thread alone, in batches of the least work area.
fn replica_visits(method: &str, rows: u32, one: bool) -> u64 {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let log = Arc::new(MemoryLog::new());
    let knowing = Arc::new(Knowing { log: Arc::clone(&log), committed: AtomicU64::new(0) });
    let primary = Database::new();
    let logged: Arc<dyn Log> = Arc::<MemoryLog>::clone(&log);
    primary.set_log(logged).unwrap();
    primary.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (N INTEGER, V VECTOR(4, FLOAT32))").unwrap();
    primary.session("APP").run(&format!("CREATE INDEX T_V ON T (V) USING {method}")).unwrap();
    primary.session("APP").commit().unwrap();
    inserted(&primary, (0, rows), one);
    let open = |db: &Database| {
        db.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into())).unwrap();
        db.set_setting("EXECUTOR.WORKERS", &number(1)).unwrap();
        db.set_setting("MEMORY.WORK_BYTES", &number(64 << 10)).unwrap();
        db.set_log_storage(Box::new(Known(Arc::clone(&knowing)))).unwrap();
        db.open_following(&fs, Path::new("/replica"), &OpenOptions::default()).unwrap()
    };
    let replica = Database::new();
    let holds = open(&replica);
    let given: Vec<_> = log.read_from(Lsn(holds.0.saturating_add(1))).collect();
    Standby::replay(&replica, &mut given.into_iter()).unwrap();
    replica.checkpoint().unwrap();
    inserted(&primary, (rows, rows.saturating_add(TOUCHED)), one);
    // Rows the checkpoint holds are changed too, so the entries mending
    // looks up are found as well as missed.
    let s = primary.session("APP");
    s.run("UPDATE T SET N = N + 1000000 WHERE N < 200").unwrap();
    s.commit().unwrap();
    knowing.committed.store(last(&log).0, Ordering::SeqCst);
    drop(replica);
    crate::index::VISITED.with(|v| v.set(0));
    let again = Database::new();
    open(&again);
    let visits = crate::index::VISITED.with(std::cell::Cell::get);
    let count = again.session("APP").open_cursor("SELECT COUNT(*) FROM T").unwrap().fetch().unwrap().unwrap();
    assert_eq!(count.first().map(ToString::to_string), Some(rows.saturating_add(TOUCHED).to_string()), "{method}: every row followed");
    visits
}

/// Verifies: [DESIGN] RULES.md D2750, D2753, D1413. A replica's database,
/// opened after a crash through 2000 rows its group knows committed after
/// its checkpoint and an update of 200 it held, mends its IVF, HNSW and DiskANN index comparing as many
/// entries over 4000 rows checkpointed as over 200, whether every row has
/// one vector or each its own. Regression test (R-TEST-7). A replica of
/// IVF indexes of a million rows read a whole list for each row it
/// followed, and took minutes before it listened.
#[test]
fn a_replica_opened_mends_its_vector_indexes_however_large() {
    let mut grew = Vec::new();
    for method in ["ivf", "hnsw", "diskann"] {
        for one in [true, false] {
            let (few, many) = (replica_visits(method, 200, one), replica_visits(method, 4000, one));
            if many > few.saturating_mul(2).saturating_add(u64::from(TOUCHED)) {
                grew.push(format!("{method} (one vector {one}): {few} entries over 200 rows, {many} over 4000"));
            }
        }
    }
    assert!(grew.is_empty(), "{grew:#?}");
}

/// The ranks of F's rows best for one pattern, ties by key, as user A reads
/// them in `db`, in a transaction of their own.
fn ranks(db: &Database) -> Vec<String> {
    let a = db.session("A");
    let sql = r#"SELECT K, RANK(B, '"grove2" | "grove5"') AS R FROM F ORDER BY R DESC NULLS LAST, K FETCH FIRST 10 ROWS ONLY"#;
    let mut cursor = a.open_cursor(sql).unwrap();
    let mut rows = Vec::new();
    while let Some(row) = cursor.fetch().unwrap() {
        rows.push(format!("{row:?}"));
    }
    drop(cursor);
    a.commit().unwrap();
    rows
}

/// Verifies: [DESIGN] RULES.md D3082, D1502. A replica's database keeps
/// the versions its replay replaces, and retires their full-text entries
/// as its primary's writes did. So Rank on the replica is the primary's
/// after an update and a delete, and stays so once either collects the
/// versions replaced.
#[test]
fn a_replica_retires_the_documents_its_primary_retired() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let log = Arc::new(MemoryLog::new());
    let knowing = Arc::new(Knowing { log: Arc::clone(&log), committed: AtomicU64::new(0) });
    let primary = Database::new();
    let logged: Arc<dyn Log> = Arc::<MemoryLog>::clone(&log);
    primary.set_log(logged).unwrap();
    primary.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE F (K INTEGER NOT NULL, B VARCHAR(100), G INTEGER)").unwrap();
    let a = primary.session("A");
    let values: Vec<String> = (0_u32..400).map(|k| format!("({k}, 'row{k} grove{} birch', {})", k % 7, k % 3)).collect();
    a.run(&format!("INSERT INTO F VALUES {}", values.join(", "))).unwrap();
    a.commit().unwrap();
    a.run("CREATE INDEX FB ON F (B) USING fulltext").unwrap();
    a.commit().unwrap();
    let replica = Database::new();
    replica.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into())).unwrap();
    replica.set_log_storage(Box::new(Known(Arc::clone(&knowing)))).unwrap();
    let holds = replica.open_following(&fs, Path::new("/replica"), &OpenOptions::default()).unwrap();
    let mut from = Lsn(holds.0.saturating_add(1));
    let mut follow = || {
        let given: Vec<_> = log.read_from(from).collect();
        from = log.end();
        Standby::replay(&replica, &mut given.into_iter()).unwrap();
    };
    follow();
    let before = ranks(&primary);
    assert_eq!(ranks(&replica), before, "followed");
    a.run("UPDATE F SET B = B || ' changed' WHERE G = 0").unwrap();
    a.run("DELETE FROM F WHERE G = 1").unwrap();
    a.commit().unwrap();
    follow();
    let written = ranks(&primary);
    assert_ne!(written, before, "the writes changed the ranks");
    assert_eq!(ranks(&replica), written, "the writes followed");
    replica.maintain().unwrap();
    primary.maintain().unwrap();
    assert_eq!((ranks(&primary), ranks(&replica)), (written.clone(), written), "collected");
}
