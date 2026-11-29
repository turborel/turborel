//! Unit tests of a pair's partitions merged a sub-part at a time in the
//! last wave (RULES.md D1326).

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::super::super::super::pipeline::Pipeline;
use super::super::super::super::{Held, Limit};
use super::super::super::regrouped::Outer;
use super::super::super::{Ordered, grouping_of, read_of};
use super::super::{Forced, How, waved_as};
use super::{HELD, NONE, WAVED, set};
use crate::db::{Database, Session};
use crate::exec::Db;
use crate::physical::{PhysicalPlanner, Plan};
use crate::storage::Row;
use crate::txn::NO_TRANSACTION;

/// Rows of S.
const ROWS: i64 = 24_000;

/// S, kept by column, of `ROWS` rows in morsels of 1,000: G is 0 in nine
/// rows of ten and else one of `spread` values, X a value of its own
/// every third row, so nearly every group of G and X is of G 0.
fn skewed(spread: i64) -> (Database, Session) {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE S (K INTEGER NOT NULL, G INTEGER NOT NULL, X INTEGER NOT NULL, F DOUBLE PRECISION NOT NULL)
             USING columnstore",
    )
    .unwrap();
    let a = db.session("A");
    for first in (0..ROWS).step_by(1000) {
        let g = |k: i64| if k.rem_euclid(10) == 3 { k.div_euclid(10).rem_euclid(spread).saturating_add(1) } else { 0 };
        let values: Vec<String> =
            (first..first.saturating_add(1000)).map(|k| format!("({k}, {}, {}, {k}.1E0)", g(k), k.div_euclid(3))).collect();
        a.run(&format!("INSERT INTO S VALUES {}", values.join(", "))).unwrap();
    }
    a.commit().unwrap();
    db.maintain().unwrap();
    set(&db, "EXECUTOR.MORSEL_ROWS", 1000);
    set(&db, "EXECUTOR.WORKERS", 3);
    (db, a)
}

/// What a pair's waves gave (`pair_waved`).
struct Waved {
    /// Each row as its values are written out, in the order given.
    rows: Vec<String>,
    /// The runs its waves ended with.
    runs: usize,
    /// The waves merged and the times their tables were written to the
    /// spill.
    counted: (usize, usize),
    /// Whether its partitions may be split into sub-parts.
    splits: bool,
}

/// The groups of `sql`, a pair of groupings of S, on `degree` threads,
/// the morsels `forced` names handed whole, its plain set functions kept
/// in a side if `sided` (RULES.md D1324), and whether its partitions may
/// be split; none if the grouping gave way, as one does under a grant too
/// small for its partitions, or under a grant so small it is planned as
/// no pair grouped by batch.
fn pair_waved(a: &Session, sql: &str, (forced, degree, sided): (Forced, usize, bool)) -> Option<Waved> {
    let (st, optimized) = a.optimized(sql).unwrap();
    let planned = PhysicalPlanner::new(&st).plan(&optimized);
    let aggregate = if let Plan::Project { input, .. } = planned { *input } else { planned };
    let aggregate = if let Plan::Parallel(part) = aggregate { part.input } else { aggregate };
    let db = Db::of(&st);
    let (outer, first) = Outer::of(&aggregate)?;
    let (mut grouping, read) = grouping_of(first, (None, Some(outer)), st.functions.seed().clone()).unwrap();
    let limit = Limit::of(&db);
    let Held::Kept(pipeline) = Pipeline::told(read, (&db, NO_TRANSACTION), &limit, &[]).unwrap() else { panic!("the pipeline gave way") };
    assert!(pipeline.count() > 20, "many morsels: {}", pipeline.count());
    grouping.read = pipeline.batched.as_ref().and_then(|by| read_of(&grouping, by));
    let unpadded = grouping.read.as_ref().map(|by_batch| by_batch.unpadded.clone());
    grouping.seed = grouping.seed.unpadded(&unpadded?);
    if sided {
        grouping.sided(&pipeline, (&db, NO_TRANSACTION), Some(true)).unwrap();
        assert!(grouping.side().is_some(), "{sql}: kept no side");
    }
    let splits = grouping.outer.as_ref().is_some_and(|second| second.splits(&grouping.spec.aggs, grouping.spec.groups.len()));
    let how = How { forced, ..How::default() };
    let Held::Kept((runs, given)) = waved_as(pipeline, &Arc::new(grouping), (&db, NO_TRANSACTION, degree), &limit, &how).unwrap() else {
        return None;
    };
    let count = runs.len();
    let rows = Ordered::of(runs, given).unwrap().collect::<Result<Vec<Row>, _>>().unwrap();
    let counted = (how.counted.0.load(Ordering::Relaxed), how.counted.1.load(Ordering::Relaxed));
    Some(Waved { rows: rows.iter().map(|row| format!("{row:?}")).collect(), runs: count, counted, splits })
}

/// Verifies: [DESIGN] (RULES.md D1326, D1113) A pair whose second grouping one
/// value of holds nearly every group of the first gives, its partitions merged
/// on three threads and the partition of that value merged and grouped again a
/// sub-part at a time, the groups, their order and each set function's value it
/// gives merged on one thread, where no partition holds more than the thread's
/// share: of a count of distinct values beside COUNT(\*), an exact sum and the
/// least of a column, each of which merges a part of the first, and of an
/// approximate sum of distinct values, whose partition is merged whole; under a
/// grant that holds every group and smaller ones, under one of which several
/// waves are merged, so the partition's groups of the waves before are frozen
/// and taken up by each sub-part, and under the least of which the groups go to
/// the spill or the grouping gives way.
///
/// Decision: a partition split by its share of the groups. Of the value
/// that holds nearly all: split, its parts judged by the first's set
/// functions. Of the approximate sum: merged whole (the set function
/// alone differs).
#[test]
fn a_pair_split_into_sub_parts_gives_the_groups_merged_alone() {
    let (db, a) = skewed(40);
    for (sql, splits) in [
        ("SELECT G, COUNT(DISTINCT X), COUNT(*), SUM(K), MIN(K) FROM S GROUP BY G", true),
        ("SELECT G, SUM(DISTINCT F) FROM S GROUP BY G", false),
    ] {
        set(&db, "MEMORY.WORK_BYTES", HELD);
        let alone = pair_waved(&a, sql, (NONE, 1, false)).expect("held whole");
        assert_eq!((alone.rows.len(), alone.splits), (41, splits), "{sql}: {:?}", alone.rows);
        let mut seen = Vec::new();
        for grant in [HELD, WAVED, 2_097_152, 1_048_576, 524_288, 262_144] {
            set(&db, "MEMORY.WORK_BYTES", grant);
            let Some(parted) = pair_waved(&a, sql, (NONE, 3, false)) else {
                seen.push((grant, 0, usize::MAX));
                continue;
            };
            assert!(parted.runs > 1, "{sql}: merged by partition: {}", parted.runs);
            assert_eq!(parted.rows, alone.rows, "{sql}, grant {grant}");
            seen.push((grant, parted.counted.0, parted.counted.1));
        }
        assert!(
            seen.iter().any(|&(_, waves, spills)| waves > 0 && spills == 0),
            "{sql}: no grant merged several waves and held them: {seen:?}"
        );
    }
}

/// Verifies: [DESIGN] (RULES.md D1326, D1324) A pair whose plain set functions
/// are kept in a side is split, and, its heavy partition merged and grouped
/// again a sub-part at a time, takes each second group's states of the side
/// once: COUNT(\*) and an exact sum beside a count of distinct values give what
/// the pair gives on one thread with no side, under a grant that holds every
/// group and smaller ones, so the sub-parts of a partition of several waves each
/// make groups of the same second value.
///
/// Decision: the side taken by the table the sub-parts' second tables
/// are merged into, not by each of them. Of the second group of G 0,
/// made by every sub-part: once.
#[test]
fn a_sided_pair_split_into_sub_parts_takes_its_side_once() {
    let (db, a) = skewed(40);
    let sql = "SELECT G, COUNT(DISTINCT X), COUNT(*), SUM(K) FROM S GROUP BY G";
    set(&db, "MEMORY.WORK_BYTES", HELD);
    let alone = pair_waved(&a, sql, (NONE, 1, false)).expect("held whole");
    assert_eq!(alone.rows.len(), 41, "{:?}", alone.rows);
    let mut seen = Vec::new();
    for grant in [HELD, WAVED, 2_097_152, 1_048_576, 524_288, 262_144] {
        set(&db, "MEMORY.WORK_BYTES", grant);
        let Some(sided) = pair_waved(&a, sql, (NONE, 3, true)) else {
            seen.push((grant, 0, usize::MAX));
            continue;
        };
        assert!(sided.splits, "a sided pair not split");
        assert!(sided.runs > 1, "merged by partition: {}", sided.runs);
        assert_eq!(sided.rows, alone.rows, "grant {grant}");
        seen.push((grant, sided.counted.0, sided.counted.1));
    }
    assert!(seen.iter().any(|&(_, waves, spills)| waves > 0 && spills == 0), "no grant merged several waves and held them: {seen:?}");
}

/// Verifies: [DESIGN] (RULES.md D1326) A split partition's groups are given in
/// the order of their numbers. Of 400 values of G beside 0, those that share the
/// partition of G 0 have their groups of G and X in every sub-part, so the
/// second's table merged of the sub-parts' makes them in the order the sub-parts
/// first meet them, not that of their first rows. Each grant gives the groups,
/// their order and their values merged on one thread.
///
/// Decision: the rows of the merged second table put in the order of
/// their numbers. Of the values that share the heavy partition: as on one
/// thread.
#[test]
fn a_split_partition_gives_its_groups_in_the_order_of_their_numbers() {
    let (db, a) = skewed(400);
    let sql = "SELECT G, COUNT(DISTINCT X), COUNT(*) FROM S GROUP BY G";
    set(&db, "MEMORY.WORK_BYTES", HELD);
    let alone = pair_waved(&a, sql, (NONE, 1, false)).expect("held whole");
    assert_eq!((alone.rows.len(), alone.splits), (401, true), "{:?}", alone.rows.first());
    for grant in [HELD, WAVED] {
        set(&db, "MEMORY.WORK_BYTES", grant);
        let parted = pair_waved(&a, sql, (NONE, 3, false)).expect("held");
        assert!(parted.runs > 1, "merged by partition: {}", parted.runs);
        assert_eq!(parted.rows, alone.rows, "grant {grant}");
    }
}

/// T, kept by column, of `ROWS` rows in morsels of 1,000: S is one of
/// `'h'` and `'h '`, equal under the column's collation that pads with
/// spaces, by turns in nine rows of ten, `'h'` first, and else one of
/// 40 other values; U a value of its own every third row.
fn padded() -> (Database, Session) {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE T (K INTEGER NOT NULL, S VARCHAR(8) NOT NULL, U INTEGER NOT NULL) USING columnstore",
    )
    .unwrap();
    let a = db.session("A");
    for first in (0..ROWS).step_by(1000) {
        let s = |k: i64| match (k.rem_euclid(10), k.rem_euclid(2)) {
            (3, _) => format!("g{}", k.div_euclid(10).rem_euclid(40)),
            (_, 0) => "h".to_owned(),
            (_, _) => "h ".to_owned(),
        };
        let values: Vec<String> = (first..first.saturating_add(1000)).map(|k| format!("({k}, '{}', {})", s(k), k.div_euclid(3))).collect();
        a.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    }
    a.commit().unwrap();
    db.maintain().unwrap();
    set(&db, "EXECUTOR.MORSEL_ROWS", 1000);
    set(&db, "EXECUTOR.WORKERS", 3);
    (db, a)
}

/// Verifies: [DESIGN] (RULES.md D1326) [ISO/IEC 9075-2:2023 §7.13 GR2] A split
/// partition's group of the second keeps the value of its first row, whichever
/// sub-part holds it, where its first groups' values are equal but unlike, as
/// strings that differ by trailing spaces are. The sub-parts' second tables
/// merged in the order of the sub-parts kept the value of the first sub-part's
/// group, `'h '` where a later sub-part held the group of the first row, `'h'`;
/// this test failed so before the fix (R-TEST-7). Each grant gives the rows of
/// one thread.
#[test]
fn a_split_partition_keeps_the_value_of_its_groups_first_row() {
    let (db, a) = padded();
    let sql = "SELECT S, COUNT(DISTINCT U) FROM T GROUP BY S";
    set(&db, "MEMORY.WORK_BYTES", HELD);
    let alone = pair_waved(&a, sql, (NONE, 1, false)).expect("held whole");
    assert_eq!((alone.rows.len(), alone.splits), (41, true), "{:?}", alone.rows);
    for grant in [HELD, WAVED] {
        set(&db, "MEMORY.WORK_BYTES", grant);
        let parted = pair_waved(&a, sql, (NONE, 3, false)).expect("held");
        assert!(parted.runs > 1, "merged by partition: {}", parted.runs);
        assert_eq!(parted.rows, alone.rows, "grant {grant}");
    }
}
