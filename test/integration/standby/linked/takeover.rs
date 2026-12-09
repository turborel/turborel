//! A takeover that serves at once (RULES.md D4288). A member promoted
//! while it holds a run of a graph index's whole cut short serves before
//! the index is built again. The index is not ready meanwhile, as INDEXES
//! tells, and its approximate searches decline. The index rebuild job
//! builds it beside the writers, puts it in the old one's place and logs a
//! run of its whole, which every member following applies. A second
//! takeover, a DROP INDEX, a failed build and a name taken meanwhile each
//! end with the index built, or gone, alike on every member.

use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, Standby, fail_next_rebuild, while_building};
use turborel::error::Code;
use turborel::log::{Log, Lsn, MemoryLog};

use super::cut::{crashed_follower, cut_primary};
use super::{METHODS, answers, insert, replayed};
use crate::common::{Scratch, rows};

/// The count of rows of the query `sql` asks through `db`.
fn counted(db: &Database, sql: &str) -> String {
    rows(&db.session("S"), sql).unwrap().concat()
}

/// Whether index `index` of `db` is ready, as INDEXES tells it.
pub(super) fn ready(db: &Database, index: &str) -> bool {
    let sql = format!("SELECT COUNT(*) FROM INFORMATION_SCHEMA.INDEXES WHERE INDEX_NAME = '{index}' AND IS_READY = 'YES'");
    counted(db, &sql) == "1"
}

/// Whether INDEXES tells index `index` of `db` not ready for a reason
/// holding `words`.
fn not_ready_for(db: &Database, index: &str, words: &str) -> bool {
    let sql = format!(
        "SELECT COUNT(*) FROM INFORMATION_SCHEMA.INDEXES WHERE INDEX_NAME = '{index}' AND IS_READY = 'NO' \
         AND NOT_READY_REASON LIKE '%{words}%'"
    );
    counted(db, &sql) == "1"
}

/// The indexes of S.T whose names begin with `prefix`, as INDEXES tells them.
fn named(db: &Database, prefix: &str) -> String {
    counted(db, &format!("SELECT COUNT(*) FROM INFORMATION_SCHEMA.INDEXES WHERE INDEX_NAME LIKE '{prefix}%'"))
}

/// Two members following a primary of `rows` rows whose run of index
/// `index` of `method` was cut, in `dir`'s `a` and `b`, the first promoted
/// on the group's log `log`, their jobs run by hand. Where the second
/// replayed the log through.
fn taken_over(dir: &Path, (index, method, rows): (&str, &str, u64), log: &Arc<MemoryLog>) -> (Database, Database, Lsn) {
    let primary = cut_primary(index, method, log, rows);
    drop(primary);
    let (a, _) = crashed_follower(&dir.join("a"), log);
    let (b, at) = crashed_follower(&dir.join("b"), log);
    a.promote(Arc::clone(log) as Arc<dyn Log>).unwrap();
    (a, b, at)
}

/// Verifies: [DESIGN] RULES.md D4288, D1584. For each graph method, a
/// member promoted holding a run of the whole graph cut short serves at
/// once, whatever the size of the index: a thousand rows or four. Its
/// index is not ready until the index rebuild job ran, and then holds
/// every row. Fails if a promotion builds the index before it serves.
#[test]
fn a_promotion_serves_before_its_cut_graph_is_built_whatever_its_size() {
    for method in METHODS {
        for size in [1_000, 4_000] {
            let scratch = Scratch::new(&format!("takeover-size-{method}-{size}"));
            let log = Arc::new(MemoryLog::new());
            let (a, _, _) = taken_over(&scratch.path("m"), ("T_TO_SIZE", method, size), &log);
            assert!(not_ready_for(&a, "T_TO_SIZE", "to be built again"), "{method} {size}");
            a.run_due().unwrap();
            assert!(ready(&a, "T_TO_SIZE"), "{method} {size}");
            assert_eq!(a.index_entries("T_TO_SIZE").unwrap(), usize::try_from(size).unwrap(), "{method} {size}");
        }
    }
}

/// Verifies: [DESIGN] RULES.md D4288, D1584. For each graph method, rows
/// written once the promoted member serves and before its index is built
/// again, and rows written while the build fills the new index, are all
/// in the graph it builds. A member following the group's log then holds
/// the graph the new primary serves, its fingerprint alike, and answers
/// as it does.
#[test]
fn writes_beside_a_background_rebuild_are_in_the_graph_every_member_holds() {
    for method in METHODS {
        let scratch = Scratch::new(&format!("takeover-writes-{method}"));
        let log = Arc::new(MemoryLog::new());
        let (a, b, at) = taken_over(&scratch.path("m"), ("T_TO_WRITES", method, 1_000), &log);
        insert(&a.session("S"), (5_000, 5_010));
        let writer = a.clone();
        while_building("T_TO_WRITES (rebuilt)", Box::new(move || insert(&writer.session("S"), (6_000, 6_010))));
        a.run_due().unwrap();
        assert!(ready(&a, "T_TO_WRITES"), "{method}");
        assert_eq!(a.index_entries("T_TO_WRITES").unwrap(), 1_020, "{method}");
        replayed(&b, &log, at);
        assert_eq!(b.linked_stamp("T_TO_WRITES").unwrap(), a.linked_stamp("T_TO_WRITES").unwrap(), "{method}");
        assert!(ready(&b, "T_TO_WRITES"), "{method}");
        assert_eq!(answers(&b), answers(&a), "{method}");
    }
}

/// Verifies: [DESIGN] RULES.md D4288, D1584. For each graph method, an
/// approximate search of the index of a member promoted declines until the
/// index is built again: with VECTOR.APPROX_FALLBACK OFF it is refused
/// (SQLCODE -900), and then it is answered.
#[test]
fn searches_decline_until_the_background_rebuild_ends() {
    for method in METHODS {
        let scratch = Scratch::new(&format!("takeover-declines-{method}"));
        let log = Arc::new(MemoryLog::new());
        let (a, _, _) = taken_over(&scratch.path("m"), ("T_TO_DECLINES", method, 1_000), &log);
        let s = a.session("S");
        s.run("SET VECTOR.APPROX_FALLBACK = 'OFF'").unwrap();
        let asked = format!(
            "SELECT N FROM T ORDER BY VECTOR_DISTANCE(V, {}, 'EUCLIDEAN') FETCH APPROX FIRST 10 ROWS ONLY HINT (VECTOR_INDEX (T T_TO_DECLINES))",
            super::vector(7, 8)
        );
        eprintln!("PLAN {:?} RUN {:?}", s.explain(&asked, &turborel::params::Params::new()), rows(&s, &asked));
        eprintln!("READY {:?}", counted(&a, "SELECT INDEX_NAME || IS_READY || COALESCE(NOT_READY_REASON, '-') FROM INFORMATION_SCHEMA.INDEXES"));
        assert_eq!(rows(&s, &asked).unwrap_err(), Code::Unsupported, "{method}");
        a.run_due().unwrap();
        assert_eq!(rows(&s, &asked).unwrap().len(), 10, "{method}");
    }
}

/// Verifies: [DESIGN] RULES.md D4288, D57. For each graph method, a member
/// promoted and deposed before its index was built again builds none, and
/// forgets it, as its job finds it held. The member promoted after it,
/// which holds the run cut too, builds the index, and the first, following
/// the group's log again, holds the graph it logs.
#[test]
fn a_second_takeover_mid_rebuild_builds_the_graph_once() {
    for method in METHODS {
        let scratch = Scratch::new(&format!("takeover-second-{method}"));
        let log = Arc::new(MemoryLog::new());
        let (a, b, at) = taken_over(&scratch.path("m"), ("T_TO_SECOND", method, 1_000), &log);
        a.depose().unwrap();
        a.run_due().unwrap();
        assert!(!not_ready_for(&a, "T_TO_SECOND", "built again"), "{method}: forgotten");
        replayed(&b, &log, at);
        b.promote(Arc::clone(&log) as Arc<dyn Log>).unwrap();
        assert!(not_ready_for(&b, "T_TO_SECOND", "to be built again"), "{method}");
        b.run_due().unwrap();
        assert!(ready(&b, "T_TO_SECOND"), "{method}");
        assert_eq!(b.index_entries("T_TO_SECOND").unwrap(), 1_000, "{method}");
    }
}

/// Verifies: [DESIGN] RULES.md D4288. For each graph method, an index
/// dropped before the index rebuild job reached it is passed over, the job
/// fails nothing, and a member following drops it too. A DROP INDEX while
/// the job fills the new index waits for the table the build holds, so
/// under LockWait::NoWait it is refused (SQLCODE -911), and the index is
/// built.
#[test]
fn drop_index_before_or_during_the_background_rebuild_ends_consistently() {
    for method in METHODS {
        let scratch = Scratch::new(&format!("takeover-drop-{method}"));
        let log = Arc::new(MemoryLog::new());
        let (a, b, at) = taken_over(&scratch.path("m"), ("T_TO_DROP", method, 1_000), &log);
        let s = a.session("S");
        s.run("DROP INDEX T_TO_DROP").unwrap();
        s.commit().unwrap();
        a.run_due().unwrap();
        assert_eq!(named(&a, "T_TO_DROP"), "0", "{method}");
        replayed(&b, &log, at);
        assert_eq!(named(&b, "T_TO_DROP"), "0", "{method}");
        let scratch = Scratch::new(&format!("takeover-dropping-{method}"));
        let log = Arc::new(MemoryLog::new());
        let (a, _, _) = taken_over(&scratch.path("m"), ("T_TO_DROPPING", method, 1_000), &log);
        let dropper = a.clone();
        let refused = Arc::new(std::sync::Mutex::new(None));
        let told = Arc::clone(&refused);
        while_building(
            "T_TO_DROPPING (rebuilt)",
            Box::new(move || {
                *told.lock().unwrap() = dropper.session("S").run("DROP INDEX T_TO_DROPPING").err().map(|e| e.code);
            }),
        );
        a.run_due().unwrap();
        assert_eq!(*refused.lock().unwrap(), Some(Code::Conflict), "{method}");
        assert!(ready(&a, "T_TO_DROPPING"), "{method}");
        assert_eq!(a.index_entries("T_TO_DROPPING").unwrap(), 1_000, "{method}");
    }
}

/// Verifies: [DESIGN] RULES.md D4288, D25. For each graph method, a build
/// again that fails leaves the index declining, INDEXES telling the
/// failure, and the index built of that name taken out. A checkpoint then
/// leaves the index out, so the database opened again finds it unbuilt
/// and due again. The build that follows puts it in place, and no index
/// of the name a build again takes is left.
#[test]
fn a_failed_background_rebuild_is_told_and_tried_again_across_a_restart() {
    for method in METHODS {
        let scratch = Scratch::new(&format!("takeover-failed-{method}"));
        let dir = scratch.path("db");
        let crashed = super::cut::crashed_primary(&dir, ("T_TO_FAILED", method));
        drop(crashed);
        let (db, _) = super::open(&dir);
        fail_next_rebuild("T_TO_FAILED");
        assert!(db.run_due().is_err(), "{method}");
        assert!(not_ready_for(&db, "T_TO_FAILED", "failed"), "{method}");
        assert_eq!(named(&db, "T_TO_FAILED"), "1", "{method}");
        db.checkpoint().unwrap();
        drop(db);
        let (db, _) = super::open(&dir);
        assert!(not_ready_for(&db, "T_TO_FAILED", "to be built again"), "{method}");
        db.run_due().unwrap();
        assert!(ready(&db, "T_TO_FAILED"), "{method}");
        assert_eq!(db.index_entries("T_TO_FAILED").unwrap(), 1_000, "{method}");
        assert_eq!(named(&db, "T_TO_FAILED"), "1", "{method}");
    }
}

/// Verifies: [DESIGN] RULES.md D4288. For each graph method, an index
/// named as the job names the index it builds again stops no build: the
/// job takes another name, builds the index, and the other stands.
#[test]
fn a_name_taken_meanwhile_stops_no_background_rebuild() {
    for method in METHODS {
        let scratch = Scratch::new(&format!("takeover-named-{method}"));
        let log = Arc::new(MemoryLog::new());
        let (a, _, _) = taken_over(&scratch.path("m"), ("T_TO_NAMED", method, 1_000), &log);
        let s = a.session("S");
        s.run(r#"CREATE INDEX "T_TO_NAMED (rebuilt)" ON T (N)"#).unwrap();
        s.commit().unwrap();
        a.run_due().unwrap();
        assert!(ready(&a, "T_TO_NAMED"), "{method}");
        assert_eq!(a.index_entries("T_TO_NAMED").unwrap(), 1_000, "{method}");
        assert_eq!(named(&a, "T_TO_NAMED"), "2", "{method}");
    }
}
