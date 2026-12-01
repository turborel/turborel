//! Recovery's rebuild in parallel, and a global index of a partitioned
//! table built by its partitions' parts, or by their scans where the
//! coordinator isolates one.

use std::path::Path;

use super::cases::{Case, ROWS, cases};
use super::{WORKERS, alike, answers, builds, create, held, readied};
use crate::common::{Kept, LOCKING, LockingEngine, Scratch, after_crash, exec, rows};
use turborel::db::{Database, OpenOptions, Opened};
use turborel::error::Code;

/// The database of files in `dir`, its settings for a build on up to
/// `degree` threads, and the sink keeping its events, told from before it
/// opens. How it opened.
fn on_files(dir: &Path, degree: i128) -> (Database, Kept, Opened) {
    let (db, kept) = (Database::new(), Kept::default());
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    db.set_job_policy(turborel::threads::JobPolicy::Manual).unwrap();
    let opened = db.open_files(&after_crash(), dir, &OpenOptions::default()).unwrap();
    readied(&db, degree);
    (db, kept, opened)
}

/// `case`'s table and index in a database of files in `dir`, its own
/// settings for builds on up to `degree` threads, the index built on one by
/// its session's setting; then the database opened again as after a crash.
/// What the index answered first, and the database recovered with its
/// events.
fn crashed_and_recovered(case: &Case, dir: &Path, degree: i128) -> (Vec<String>, Database, Kept) {
    let (crashed, kept, _) = on_files(dir, degree);
    (case.define)(&crashed);
    let s = crashed.session("S");
    case.insert(&s, 0..ROWS);
    s.commit().unwrap();
    exec(&s, "SET EXECUTOR.DEGREE = 1").unwrap();
    create(case, &s);
    assert!(builds(case, &kept).iter().all(|(workers, ..)| *workers == 1), "{}: the session's degree", case.method);
    let first = answers(case, (&crashed, &s), case.exact);
    let (db, kept, opened) = on_files(dir, degree);
    assert!(matches!(opened, Opened::Recovered(_)), "{}: {opened:?}", case.method);
    drop((s, crashed));
    (first, db, kept)
}

/// The methods whose structure the log holds, which recovery applies from
/// its records and builds again of no rows (RULES.md D1584).
const LINKED: [&str; 3] = ["hnsw", "diskann", "hybrid"];

/// Verifies: [DESIGN] RULES.md D1520, D1526, D41, D1584. Recovery rebuilds
/// each built-in method's index of a table the log alone holds on the
/// database's four threads, as its event tells, and on one where its
/// setting says one, but for a graph index, which its records give it. The two answer alike, and an index answering exactly
/// answers as it did before the crash. Each holds the entries it held,
/// and the two hold the same, record by record or row and vector by row
/// and vector, each structure sound (RULES.md D1529).
#[test]
fn recovery_rebuilds_each_index_in_parallel() {
    for case in cases() {
        let scratch = Scratch::new(&format!("parallel-builds-recovered-{}", case.method.replace(' ', "-")));
        let (first, many, many_kept) = crashed_and_recovered(&case, &scratch.path("many"), WORKERS);
        let (_, alone, alone_kept) = crashed_and_recovered(&case, &scratch.path("alone"), 1);
        if !LINKED.contains(&case.method) {
            for (workers, parts, _) in builds(&case, &many_kept) {
                assert_eq!(workers, u64::try_from(WORKERS).unwrap().min(parts), "{}: rebuilt on four threads", case.method);
            }
            assert!(builds(&case, &alone_kept).iter().all(|(workers, ..)| *workers == 1), "{}: rebuilt on one", case.method);
        }
        let recovered = answers(&case, (&many, &many.session("S")), true);
        assert_eq!(recovered, answers(&case, (&alone, &alone.session("S")), true), "{}", case.method);
        alike(&case, &held(&case, &alone), &held(&case, &many));
        assert_eq!(answers(&case, (&many, &many.session("S")), case.exact), first, "{}: as before the crash", case.method);
    }
}

/// The global index of S.T's constraint ONE_V.
const GLOBAL: &str = "S.T.ONE_V\u{0}\u{0}GLOBAL";

/// A database in memory, its settings for builds on up to `degree`
/// threads, of S.T partitioned by range of K into four, of `ROWS` rows,
/// and a fifth row its session wrote and has not committed, then the
/// constraint UNIQUE (V) added by that session, made a global index.
fn partitioned(degree: i128) -> (Database, Kept) {
    let (db, kept) = (Database::new(), Kept::default());
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    readied(&db, degree);
    db.schema("CREATE SCHEMA AUTHORIZATION S").unwrap();
    let s = db.session("S");
    exec(&s, "CREATE TABLE T (K INTEGER NOT NULL, V INTEGER NOT NULL) PARTITION BY RANGE (K)").unwrap();
    for p in 0..4 {
        exec(&s, &format!("CREATE TABLE T{p} PARTITION OF T FOR VALUES FROM ({}) TO ({})", p * 1000, p * 1000 + 1000)).unwrap();
    }
    for start in (0..ROWS).step_by(250) {
        let values: Vec<String> = (start..start + 250).map(|k| format!("({}, {k})", (k * 7) % 4000)).collect();
        exec(&s, &format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    }
    exec(&s, "COMMIT").unwrap();
    exec(&s, "INSERT INTO T VALUES (3999, 99999)").unwrap();
    exec(&s, "ALTER TABLE T ADD CONSTRAINT ONE_V UNIQUE (V)").unwrap();
    exec(&s, "COMMIT").unwrap();
    (db, kept)
}

/// Verifies: [EXTENSION] RULES.md D1524, D157, D447. A UNIQUE constraint
/// added to a partitioned table, its global index, is filled on four
/// threads, its parts those of every partition, with an entry of each
/// committed row and of the row its transaction wrote. It holds the
/// entries the index filled on one thread holds, finds the rows by its
/// key, and refuses a second row of a key.
///
/// With the test after it, MC/DC of the fill's two decisions, whether a
/// partition is scanned, every partition keeping versions or none written,
/// and whether a row scanned is passed over, every partition keeping
/// versions and the row committed. Here every partition keeps versions, so
/// the partition written and one not written are the pair of the first's
/// second condition, and the row written and a row committed beside it are
/// the pair of the second's.
#[test]
fn a_global_index_is_filled_by_its_partitions_parts() {
    let (many, many_kept) = partitioned(WORKERS);
    let (alone, alone_kept) = partitioned(1);
    let told = |kept: &Kept| {
        kept.events().iter().rev().find_map(|e| {
            if let turborel::diagnostics::Event::IndexBuilt { index, workers, parts, .. } = e
                && index == GLOBAL
            {
                return Some((*workers, *parts));
            }
            None
        })
    };
    let ((workers, parts), (one, _)) = (told(&many_kept).unwrap(), told(&alone_kept).unwrap());
    assert!(parts >= 8, "each partition's parts, {parts}");
    assert_eq!((workers, one), (u64::try_from(WORKERS).unwrap(), 1));
    let expected = usize::try_from(ROWS + 1).unwrap();
    assert_eq!((many.index_entries(GLOBAL).unwrap(), alone.index_entries(GLOBAL).unwrap()), (expected, expected));
    let s = many.session("S");
    assert_eq!(rows(&s, "SELECT K FROM T WHERE V = 77"), Ok(vec!["539".to_owned()]));
    assert_eq!(rows(&s, "SELECT K FROM T WHERE V = 99999"), Ok(vec!["3999".to_owned()]));
    assert_eq!(exec(&s, "INSERT INTO T VALUES (5, 77)"), Err(Code::Constraint));
}

/// Verifies: [EXTENSION] RULES.md D1524, D447. A UNIQUE constraint added
/// to a partitioned table one of whose partitions the coordinator isolates,
/// by its table locks, is filled by a scan of every partition as its
/// transaction sees them. It holds an entry of each committed row and of
/// each row the transaction wrote, in either partition, and refuses a
/// second row of a key.
///
/// MC/DC, with the test before it, of the fill's two decisions. A
/// partition not written is scanned here and not there, the pair of the
/// first decision's first condition. A committed row is entered here and
/// passed over there, the pair of the second decision's first condition.
#[test]
fn a_global_index_over_a_partition_the_coordinator_isolates_is_filled_by_scans() {
    let db = Database::new();
    db.register_engine(Box::new(LockingEngine)).unwrap();
    readied(&db, WORKERS);
    db.schema("CREATE SCHEMA AUTHORIZATION S").unwrap();
    let s = db.session("S");
    exec(&s, "CREATE TABLE T (K INTEGER NOT NULL, V INTEGER NOT NULL) PARTITION BY RANGE (K)").unwrap();
    exec(&s, "CREATE TABLE T0 PARTITION OF T FOR VALUES FROM (0) TO (100)").unwrap();
    exec(&s, &format!("CREATE TABLE T1 PARTITION OF T FOR VALUES FROM (100) TO (200) USING {LOCKING}")).unwrap();
    let values: Vec<String> = (0..200).map(|k| format!("({k}, {k})")).collect();
    exec(&s, &format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    exec(&s, "COMMIT").unwrap();
    exec(&s, "INSERT INTO T VALUES (150, 1000), (50, 1001)").unwrap();
    exec(&s, "ALTER TABLE T ADD CONSTRAINT ONE_V UNIQUE (V)").unwrap();
    exec(&s, "COMMIT").unwrap();
    assert_eq!(db.index_entries(GLOBAL).unwrap(), 202);
    assert_eq!(rows(&s, "SELECT K FROM T WHERE V = 1000"), Ok(vec!["150".to_owned()]));
    assert_eq!(rows(&s, "SELECT K FROM T WHERE V = 120"), Ok(vec!["120".to_owned()]));
    assert_eq!(exec(&s, "INSERT INTO T VALUES (5, 1001)"), Err(Code::Constraint));
}
