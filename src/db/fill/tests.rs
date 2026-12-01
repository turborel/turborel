//! Unit tests of a fill's degree, its parts, the first part to fail, an
//! ordered part's spill, and the pieces of a sorted load's jobs.

use super::ordered::part_entries;
use super::parts::Parts;
use super::sorted::Failed;
use super::*;
use crate::db::Database;
use crate::error::{Code, SqlError};
use crate::index::BTREE_METHOD;
use crate::spill::Area;

/// Rows of S.T.
const ROWS: usize = 2000;

/// A database with S.T (K INTEGER, V CHAR(8)) of `ROWS` rows and index T_K
/// on K.
fn database() -> Database {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (K INTEGER, V CHAR(8))").unwrap();
    let s = db.session("S");
    let values: Vec<String> = (0..ROWS).map(|k| format!("({k}, 'v{k}')")).collect();
    s.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    s.commit().unwrap();
    db.create_index("T_K", "S.T", &["K"], BTREE_METHOD).unwrap();
    db
}

/// What a statement asks of `degree`, morsels of `morsel` rows and
/// `least` rows least.
fn asked(degree: usize, morsel: usize, least: usize) -> Asked {
    Asked { degree, morsel, least, stop: None }
}

/// Verifies: [DESIGN] RULES.md D1520, D1524. A table's versions are cut
/// into morsels of about EXECUTOR.MORSEL_ROWS rows, the parts, which
/// together give one entry for each row. A fill's degree is
/// EXECUTOR.DEGREE, every worker for 0, no more than the workers and the
/// parts, and 1 for a table of fewer rows than EXECUTOR.PARALLEL_MIN_ROWS.
#[test]
fn a_fills_parts_and_degree_follow_its_settings() {
    let st = database().snapshot().unwrap();
    let ix = st.catalog.index("T_K").cloned().unwrap();
    let parts = Parts::of(&st, &ix, Timestamp::MAX, (100, None)).unwrap();
    assert!(parts.len() >= ROWS.checked_div(100).unwrap(), "{} parts", parts.len());
    assert_eq!(parts.rows(), ROWS);
    let entries: usize = (0..parts.len()).map(|n| parts.entries(n).inspect(|e| assert!(e.is_ok())).count()).sum();
    assert_eq!(entries, ROWS, "one entry a row");
    let workers = workers_of(&st);
    assert_eq!(asked(0, 100, 0).degree(&st, &parts), workers.min(parts.len()));
    assert_eq!(asked(3, 100, 0).degree(&st, &parts), 3.min(workers));
    assert_eq!(asked(1, 100, 0).degree(&st, &parts), 1);
    assert_eq!(asked(0, 100, ROWS + 1).degree(&st, &parts), 1, "fewer rows than the least");
    assert_eq!(asked(0, 100, ROWS).degree(&st, &parts), workers.min(parts.len()), "as many as the least");
    let whole = Parts::of(&st, &ix, Timestamp::MAX, (ROWS * 2, None)).unwrap();
    assert_eq!(asked(0, ROWS * 2, 0).degree(&st, &whole), workers.min(whole.len()));
    assert!(whole.len() <= 2, "the versions awaiting collection and one range: {}", whole.len());
}

/// Verifies: [DESIGN] RULES.md D1522. Of parts failing on several threads,
/// the error kept is the first part's, whatever order they fail in. A part
/// after it is past it, and it and those before are not.
///
/// MC/DC of the decision to keep a failure, none kept or the part before
/// the one kept. Part 5 and part 7 are the pair of the first condition,
/// none kept against one kept and after it. Part 2 and part 7 are the pair
/// of the second, both with one kept, one before it and one after.
#[test]
fn the_first_part_to_fail_is_the_one_raised() {
    let failed = Failed::default();
    assert!(!failed.past(usize::MAX - 1), "none failed");
    let error = |n: usize| SqlError::new(Code::Data, format!("part {n}"));
    for n in [5, 2, 7] {
        failed.fail(n, error(n));
    }
    assert!(failed.past(3) && !failed.past(2) && !failed.past(1));
    assert_eq!(failed.first().map(|e| e.msg), Some("part 2".to_owned()));
}

/// Verifies: [DESIGN] RULES.md D1525, D38. A part whose entries pass its
/// share of the work area is written to a spill area, and read back gives
/// the entries it held in the order made, as one held in memory does.
#[test]
fn an_ordered_part_past_its_share_spills_and_reads_back() {
    let st = database().snapshot().unwrap();
    let ix = st.catalog.index("T_K").cloned().unwrap();
    let parts = Parts::of(&st, &ix, Timestamp::MAX, (ROWS * 2, None)).unwrap();
    let last = parts.len() - 1;
    let read = |bytes: usize| part_entries(&parts, last, (&st.work, Area::new(bytes, 4096)), &st.types).unwrap();
    let (kept, spilled) = (read(usize::MAX), read(64));
    assert!(!kept.0, "held in memory");
    assert!(spilled.0, "spilled");
    assert_eq!(kept.1.len(), ROWS);
    assert_eq!(kept.1, spilled.1);
}

/// A job no load cut.
struct Stray;

/// Verifies: [DESIGN] RULES.md D1568. A fill's workers run each piece of a
/// job through the fill's own reference to its index, so a load that cut
/// no pieces, as a b-tree's, refuses one with SQLCODE -910, on any thread
/// and in turn on one.
#[test]
fn a_fills_workers_run_a_jobs_pieces_through_its_index() {
    use crate::index::InTurn;
    let db = database();
    let st = db.snapshot().unwrap();
    let index = Arc::clone(st.index_of("T_K").unwrap());
    let kind = LoadKind::BesideWriters;
    let pieces = sorted::FillPieces { workers: spread::Workers { st: &st, stop: None, degree: 4 }, index: Arc::clone(&index), kind };
    assert_eq!(crate::index::Pieces::degree(&pieces), 4);
    let refused = crate::index::Pieces::each(&pieces, Arc::new(Stray), 3).unwrap_err();
    assert_eq!(refused.sqlcode(), -910_i32);
    let load = index.sorted_load(kind).unwrap();
    let alone = InTurn(load);
    assert_eq!(crate::index::Pieces::degree(&alone), 1);
    assert_eq!(crate::index::Pieces::each(&alone, Arc::new(Stray), 2).unwrap_err().sqlcode(), -910_i32);
    assert!(crate::index::Pieces::each(&alone, Arc::new(Stray), 0).is_ok(), "no piece runs none");
}
