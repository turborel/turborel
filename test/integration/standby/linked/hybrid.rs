//! A hybrid index on every copy (RULES.md D1584). Its vector part's links
//! are logged as a graph index's are, and its text part takes the rows
//! each copy replays. Two followers, a recovery of a crash and a restore
//! hold both parts as the primary holds them, whether the index was made
//! before the last checkpoint or after it.

use std::sync::Arc;

use turborel::clock::FixedClock;
use turborel::db::backup::BackupOptions;
use turborel::db::{Database, Opened, Session, Standby};
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::threads::JobPolicy;

use super::begun::first_linked;
use super::{DIMS, following_by_hand, on_threads, open, replayed, vector};
use crate::backups::{dir_target, options, restored};
use crate::common::{Scratch, rows};

/// The words a text is made of.
const WORDS: [&str; 6] = ["amber", "birch", "cedar", "delta", "ember", "fjord"];

/// The text of row `n`.
fn text(n: u64) -> String {
    let at = |i: u64| WORDS[usize::try_from((n * 5 + i * 7) % 6).unwrap()];
    format!("row{n} {} {} grove{}", at(0), at(1), n % 41)
}

/// Rows `from..to` of S.D inserted through `s`, committed.
fn insert(s: &Session, (from, to): (u64, u64)) {
    for start in (from..to).step_by(100) {
        let values: Vec<String> = (start..to.min(start + 100)).map(|n| format!("({n}, '{}', {})", text(n), vector(n, DIMS))).collect();
        s.run(&format!("INSERT INTO D VALUES {}", values.join(","))).unwrap();
    }
    s.commit().unwrap();
}

/// The schema S of table D, 1,000 rows in it, and its hybrid index D_H
/// built on `degree` threads, in `db`.
fn made(db: &Database, degree: i64) {
    db.set_job_policy(JobPolicy::Manual).unwrap();
    on_threads(db, degree);
    db.schema("CREATE SCHEMA AUTHORIZATION S CREATE TABLE D (N INTEGER, B VARCHAR(100), V VECTOR(8, FLOAT32))").unwrap();
    let s = db.session("S");
    insert(&s, (0, 1_000));
    s.run("CREATE HYBRID VECTOR INDEX D_H ON D (B, V)").unwrap();
    s.commit().unwrap();
}

/// Rows of S.D inserted, deleted and updated through `s`, some rolled
/// back, one to a savepoint.
fn changed(s: &Session) {
    insert(s, (2_000, 2_300));
    s.run("DELETE FROM D WHERE N >= 100 AND N < 160").unwrap();
    s.run("UPDATE D SET B = 'changed amber' WHERE MOD(N, 89) = 5").unwrap();
    s.commit().unwrap();
    s.run(&format!("INSERT INTO D VALUES (7000, 'undone grove2', {})", vector(7, DIMS))).unwrap();
    s.run("ROLLBACK").unwrap();
    s.run("SAVEPOINT P").unwrap();
    s.run("DELETE FROM D WHERE N >= 300 AND N < 330").unwrap();
    s.run("ROLLBACK TO SAVEPOINT P").unwrap();
    s.commit().unwrap();
}

/// An index's count of changes and fingerprint.
type Stamp = (Option<u64>, Option<u64>);

/// The count of changes and fingerprint of D_H, its text part's rows of three words and its
/// nearest rows of two vectors, through `db`.
fn held(db: &Database) -> (Stamp, Vec<Vec<String>>) {
    let s = db.session("S");
    let words = ["grove4", "amber", "changed"].map(|w| format!("SELECT N FROM D WHERE TEXT_MATCHES(B, '{w}') ORDER BY N"));
    let near = [3, 1_000_003]
        .map(|q| format!("SELECT N FROM D ORDER BY VECTOR_DISTANCE(V, {}, 'EUCLIDEAN') FETCH APPROX FIRST 10 ROWS ONLY", vector(q, DIMS)));
    let plan = s.explain(&words[0], &turborel::params::Params::new()).unwrap();
    assert!(plan.contains("D_H"), "{plan}");
    let found = words.iter().chain(&near).map(|sql| rows(&s, sql).unwrap()).collect();
    s.commit().unwrap();
    (db.linked_stamp("D_H").unwrap(), found)
}

/// Verifies: [DESIGN] RULES.md D1584, D57. For a hybrid index built on one
/// thread and on four, then its rows changed, some changes rolled back and
/// one to a savepoint, databases following the primary's log hold its
/// vector part's graph, by its fingerprint and its count of changes, and
/// its text part's rows, once built and once changed: each answers every
/// search as the primary does.
#[test]
fn two_followers_hold_both_parts_of_a_hybrid_index() {
    for degree in [1, 4] {
        let log = Arc::new(MemoryLog::new());
        let primary = Database::new();
        primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
        made(&primary, degree);
        let built = held(&primary);
        let (a, b) = (following_by_hand(), following_by_hand());
        let at = replayed(&a, &log, Lsn(0));
        assert_eq!(held(&a), built, "{degree}: built");
        changed(&primary.session("S"));
        let expected = held(&primary);
        assert!(expected.0.1.is_some() && expected.1.iter().all(|r| !r.is_empty()), "{degree}: {expected:?}");
        replayed(&a, &log, at);
        replayed(&b, &log, Lsn(0));
        assert_eq!((held(&a), held(&b)), (expected.clone(), expected), "{degree}: changed");
    }
}

/// Verifies: [DESIGN] RULES.md D1584. A database following given the
/// primary's records through a hybrid index's definition, and not the run
/// of its vector part's whole graph after it, fills its text part of its
/// rows and builds no graph: its text searches give the primary's rows,
/// and a nearest search reads the table, giving the exact rows. Given the
/// run, it answers every search as the primary does.
#[test]
fn a_follower_given_a_hybrid_definition_alone_searches_its_text() {
    let log = Arc::new(MemoryLog::new());
    let primary = Database::new();
    primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    made(&primary, 1);
    let expected = held(&primary);
    let run = first_linked(&log);
    let follower = following_by_hand();
    let before = log.read_from(Lsn(0)).take_while(|read| read.as_ref().is_ok_and(|(at, _)| *at < run));
    Standby::replay(&follower, &mut before.collect::<Vec<_>>().into_iter()).unwrap();
    let s = follower.session("S");
    let near = format!("SELECT N FROM D ORDER BY VECTOR_DISTANCE(V, {}, 'EUCLIDEAN') FETCH APPROX FIRST 10 ROWS ONLY", vector(3, DIMS));
    let exact = near.replace("APPROX ", "");
    assert_eq!(rows(&s, &near), rows(&s, &exact), "the table read");
    let words = rows(&s, "SELECT N FROM D WHERE TEXT_MATCHES(B, 'grove4') ORDER BY N").unwrap();
    s.commit().unwrap();
    assert_eq!(Some(&words), expected.1.first(), "its text part");
    Standby::replay(&follower, &mut log.read_from(run)).unwrap();
    assert_eq!(held(&follower), expected);
}

/// Verifies: [DESIGN] RULES.md D1584, D25. A database crashed with a
/// hybrid index, made after its last checkpoint and before it, and an
/// insert logged but never committed, recovered by the replay of its log,
/// holds both parts sound and answers each search of them as the crashed
/// one did, and the uncommitted row is in neither. Recovery takes back
/// that row and the versions awaiting collection from the graph as well,
/// so its fingerprint is not the crashed graph's, and what it holds entry
/// by entry is what a rebuild holds (`parallel/builds/rebuilt.rs`).
#[test]
fn recovery_holds_both_parts_of_a_hybrid_index() {
    for checkpointed in [false, true] {
        let scratch = Scratch::new(&format!("linked-hybrid-{checkpointed}"));
        let dir = scratch.path("db");
        let (crashed, _) = open(&dir);
        made(&crashed, 4);
        changed(&crashed.session("S"));
        if checkpointed {
            crashed.checkpoint().unwrap();
        }
        insert(&crashed.session("S"), (5_000, 5_200));
        let open_tx = crashed.session("S");
        open_tx.run(&format!("INSERT INTO D VALUES (9999, 'grove4 unseen', {})", vector(3, DIMS))).unwrap();
        // A commit after syncs the log through the insert's changes.
        insert(&crashed.session("S"), (6_000, 6_001));
        let expected = held(&crashed);
        let (db, opened) = open(&dir);
        assert!(matches!(opened, Opened::Recovered(_)), "{checkpointed}: {opened:?}");
        let found = held(&db);
        assert_eq!(found.1, expected.1, "{checkpointed}");
        let contents = db.index_contents("D_H").unwrap();
        assert_eq!(contents.broken, Vec::<String>::new(), "{checkpointed}: both parts are sound");
        drop((open_tx, crashed));
    }
}

/// Verifies: [DESIGN] RULES.md D1584, D160. A backup of a database holding
/// a hybrid index restores to one holding both its parts alike.
#[test]
fn a_restore_holds_both_parts_of_a_hybrid_index() {
    let scratch = Scratch::new("linked-hybrid-restored");
    let clock = Arc::new(FixedClock::at(1_000));
    let db = crate::backups::open(&scratch.path("db"), &clock);
    made(&db, 4);
    changed(&db.session("S"));
    let expected = held(&db);
    let location = dir_target(&scratch.path("target"));
    db.backup(&BackupOptions { location: location.clone(), ..BackupOptions::default() }).unwrap();
    let back = restored(&options(&scratch.path("back"), &location), &clock);
    let found = held(&back);
    assert_eq!((found.0.1, found.1), (expected.0.1, expected.1));
}
