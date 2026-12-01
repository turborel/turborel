//! IVF lists the same on every copy (RULES.md D1580). The primary logs
//! what its IVF index trained, and a database following its log trains
//! nothing of its own but takes that, so the two hold the centroids bit
//! for bit and the same rows in each list, after a build beside writers
//! on many threads and after retraining, and answer alike. Recovery takes
//! the record as a database following does.

use std::sync::Arc;

use turborel::db::{Database, OpenOptions, Opened, Standby};
use turborel::log::record::Record;
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::threads::JobPolicy;
use turborel::value::types::TypeRegistry;
use turborel::value::{Decimal, Value};

use crate::common::{Scratch, after_crash, rows};

/// The tag of a record of what an index trained.
const TRAINED: u8 = 28;

/// A vector of 16 dimensions of row `n`, near one of 16 centres.
fn vector(n: u64) -> String {
    let unit = |seed: u64| {
        let x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (seed >> 7);
        f64::from(u32::try_from(x >> 40).unwrap()) / 16_777_216.0
    };
    let parts: Vec<String> = (0..16).map(|d| format!("{:.2}", unit((n % 16) * 131 + d) * 10.0 + unit(n * 977 + d) * 2.0)).collect();
    format!("TO_VECTOR('[{}]', 16, 'FLOAT32')", parts.join(","))
}

/// Inserts rows `from..to` into S.T through `db`, committed.
fn insert(db: &Database, (from, to): (u64, u64)) {
    let s = db.session("S");
    for start in (from..to).step_by(250) {
        let values: Vec<String> = (start..to.min(start + 250)).map(|n| format!("({n}, {})", vector(n))).collect();
        s.run(&format!("INSERT INTO T VALUES {}", values.join(","))).unwrap();
    }
    s.commit().unwrap();
}

/// A primary logging to `log`, its builds on four threads of small
/// morsels, its background work run only when asked, of S.T holding 3,000
/// rows and IVF index T_V.
fn primary(log: &Arc<MemoryLog>) -> Database {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_log(Arc::clone(log) as Arc<dyn Log>).unwrap();
    for (name, n) in [("EXECUTOR.WORKERS", 4), ("EXECUTOR.DEGREE", 4), ("EXECUTOR.MORSEL_ROWS", 64), ("EXECUTOR.PARALLEL_MIN_ROWS", 0)] {
        db.set_setting(name, &Value::Exact(Decimal::new(n, 0))).unwrap();
    }
    db.schema("CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (N INTEGER, V VECTOR(16, FLOAT32))").unwrap();
    insert(&db, (0, 3_000));
    let s = db.session("S");
    s.run("CREATE INDEX T_V ON T (V) USING ivf WITH (IVF.METRIC = EUCLIDEAN)").unwrap();
    s.commit().unwrap();
    db.maintain().unwrap();
    db
}

/// A database following another's log, its background work run only when
/// asked.
fn following() -> Database {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_log(Arc::new(MemoryLog::new())).unwrap();
    db
}

/// Gives `follower` the records of `log` from `from`, those `keep` takes,
/// has it do its maintenance, and gives where the log ends.
fn replayed(follower: &Database, log: &MemoryLog, from: Lsn, keep: &dyn Fn(&[u8]) -> bool) -> Lsn {
    let mut records = log.read_from(from).filter(|read| match read {
        Ok((_, bytes)) => keep(bytes),
        Err(_) => true,
    });
    Standby::replay(follower, &mut records).unwrap();
    follower.maintain().unwrap();
    log.end()
}

/// The kind of the record `bytes` holds.
fn kind(bytes: &[u8]) -> u8 {
    Record::decode(bytes, &TypeRegistry::default()).unwrap().change.kind()
}

/// The nearest rows of five queries through `db`, read on four threads.
fn answers(db: &Database) -> Vec<Vec<String>> {
    let s = db.session("S");
    let asked = |q: u64| format!("SELECT N FROM T ORDER BY VECTOR_DISTANCE(V, {}, 'EUCLIDEAN') FETCH APPROX FIRST 10 ROWS ONLY", vector(q));
    let found = (0..5).map(|q| rows(&s, &asked(q * 7_919 + 1_000_003)).unwrap()).collect();
    s.commit().unwrap();
    found
}

/// Verifies: [DESIGN] RULES.md D1580, D1565, D57. A primary builds an IVF
/// index on four threads beside nothing, its entries reaching its one list
/// in the threads' order, and trains it. A database following its log,
/// given its records, holds the centroids bit for bit and the same rows in
/// each list, and answers the nearest queries alike. Grown fourfold, the
/// primary trains again, and the copy, given the rest, holds what it holds
/// again. A copy given every record but those of what was trained trains
/// nothing of its own, its maintenance done, and stays one list.
#[test]
fn a_following_database_holds_the_primarys_lists() {
    let log = Arc::new(MemoryLog::new());
    let primary = primary(&log);
    let (copy, bare) = (following(), following());
    let at = replayed(&copy, &log, Lsn(0), &|_| true);
    let lists = primary.index_lists("T_V").unwrap().unwrap();
    assert!(lists.1.len() > 1, "trained: {} lists", lists.1.len());
    assert_eq!(copy.index_lists("T_V").unwrap().unwrap(), lists);
    assert_eq!(answers(&copy), answers(&primary));
    let logged: Vec<u8> = log.read_from(Lsn(0)).map(|read| kind(&read.unwrap().1)).collect();
    assert!(logged.contains(&TRAINED), "{logged:?}");

    insert(&primary, (3_000, 12_000));
    primary.maintain().unwrap();
    let retrained = primary.index_lists("T_V").unwrap().unwrap();
    assert_ne!(retrained.0, lists.0, "trained again");
    replayed(&copy, &log, at, &|_| true);
    assert_eq!(copy.index_lists("T_V").unwrap().unwrap(), retrained);
    assert_eq!(answers(&copy), answers(&primary));

    replayed(&bare, &log, Lsn(0), &|bytes| kind(bytes) != TRAINED);
    assert_eq!(bare.index_lists("T_V").unwrap().unwrap().1.len(), 1, "a copy following trains nothing of its own");
}

/// Verifies: [DESIGN] RULES.md D1580, D25. A database crashed after its IVF
/// index trained, recovered by the replay of its log, holds the centroids
/// bit for bit and the same rows in each list, and answers alike.
#[test]
fn recovery_takes_what_was_trained() {
    let scratch = Scratch::new("trained-recovered");
    let dir = scratch.path("db");
    let open = || {
        let db = Database::new();
        db.set_job_policy(JobPolicy::Manual).unwrap();
        db.set_setting("CHECKPOINT.AFTER_CHANGES", &Value::Exact(Decimal::new(i128::from(i64::MAX), 0))).unwrap();
        let opened = db.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
        (db, opened)
    };
    let (crashed, _) = open();
    crashed.schema("CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (N INTEGER, V VECTOR(16, FLOAT32))").unwrap();
    insert(&crashed, (0, 3_000));
    let s = crashed.session("S");
    s.run("CREATE INDEX T_V ON T (V) USING ivf WITH (IVF.METRIC = EUCLIDEAN)").unwrap();
    s.commit().unwrap();
    insert(&crashed, (3_000, 12_000));
    crashed.maintain().unwrap();
    let (lists, found) = (crashed.index_lists("T_V").unwrap().unwrap(), answers(&crashed));
    let (db, opened) = open();
    assert!(matches!(opened, Opened::Recovered(_)), "{opened:?}");
    assert_eq!(db.index_lists("T_V").unwrap().unwrap(), lists);
    assert_eq!(answers(&db), found);
    drop((s, crashed));
}
