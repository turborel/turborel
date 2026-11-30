//! Unit tests of a row table's split cut where another member cut its own
//! (RULES.md D1508), of the row store and of the column store, its groups
//! straddling the cuts, sorted and not, with rows the tree shadows.

use super::*;
use crate::storage::{Batch, Cuts, Split};

/// The keys `table`'s scan gives, of rows of ids from `first` up to `end`.
fn scanned_within(table: &Arc<RowTable>, (first, end): (RowId, Option<RowId>)) -> Vec<String> {
    let rows = Arc::clone(table).scan(NO_TRANSACTION, &[0, 1]).map(Result::unwrap);
    let mut keys: Vec<String> = rows.filter(|(id, _)| *id >= first && end.is_none_or(|e| *id < e)).map(|(_, r)| r[0].to_string()).collect();
    keys.sort();
    keys
}

/// The keys of the rows of `batches`, in order.
fn batch_keys(batches: impl Iterator<Item = Batch>) -> Vec<String> {
    let mut keys: Vec<String> =
        batches.flat_map(|b| (0..b.rows).map(move |r| b.cell(0, r).to_value().to_string()).collect::<Vec<_>>()).collect();
    keys.sort();
    keys
}

/// Of each morsel of `split`, the keys it gives by rows, by batches, and
/// by batches with what was judged of them, each sorted, of those whose
/// key `keep` keeps.
fn morsel_keys(split: &Arc<dyn Split>, keep: &dyn Fn(&str) -> bool) -> Vec<[Vec<String>; 3]> {
    let kept = |keys: Vec<String>| keys.into_iter().filter(|k| keep(k)).collect::<Vec<_>>();
    (0..split.morsels())
        .map(|n| {
            let mut rows: Vec<String> = split.morsel(n).map(|r| r.unwrap().1[0].to_string()).collect();
            rows.sort();
            let batches = batch_keys(split.morsel_batches(n, &[]).unwrap().map(Result::unwrap));
            let vetted = batch_keys(split.morsel_vetted(n, (&[], &[])).unwrap().map(|b| b.unwrap().0));
            [kept(rows), kept(batches), kept(vetted)]
        })
        .collect()
}

/// The ranges of row ids of the morsels of a split at `cuts`.
fn ranges(cuts: &[RowId]) -> Vec<(RowId, Option<RowId>)> {
    let starts = std::iter::once(0).chain(cuts.iter().copied());
    starts.zip(cuts.iter().copied().map(Some).chain(std::iter::once(None))).collect()
}

/// Which of a scan's keys a test keeps.
type Keep<'k> = &'k dyn Fn(&str) -> bool;

/// Asserts that `table` split at `cuts`, under `condition` if given, gives
/// in each morsel, by rows, batches and vetted batches alike, the rows of
/// its ids the scan gives, of those whose key `keep` keeps.
fn honours(table: &Arc<RowTable>, cuts: &[RowId], (condition, keep): (Option<&Conjunction>, Keep<'_>)) {
    let split = Arc::clone(table).split_at(NO_TRANSACTION, &[0, 1], condition, cuts).unwrap();
    assert_eq!(split.cuts(), Some(Cuts::Rows(cuts.to_vec())), "its cuts as given");
    let given = morsel_keys(&split, keep);
    assert_eq!(given.len(), cuts.len().saturating_add(1));
    for (n, (keys, range)) in given.iter().zip(ranges(cuts)).enumerate() {
        let expected: Vec<String> = scanned_within(table, range).into_iter().filter(|k| keep(k)).collect();
        for (way, got) in ["rows", "batches", "vetted batches"].iter().zip(keys) {
            assert_eq!(got, &expected, "morsel {n} by {way}");
        }
    }
}

/// A column store table of 5000 rows, frozen in two groups of 2048, sorted
/// by its text if `sorted`, the row of key 1500 changed and that of key
/// 2500 deleted, so the tree shadows them; and its rows' ids.
fn straddled(files: &TableFiles, sorted: bool) -> (Arc<RowTable>, Vec<RowId>) {
    let mut options = options(0);
    if sorted {
        options.columns.as_mut().unwrap().order = Places::of(&[1]);
    }
    let table = Arc::new(RowTable::create(files, &TYPES, options).unwrap());
    let ids: Vec<RowId> = (0..5000).map(|n| table.insert(NO_TRANSACTION, row(n)).unwrap()).collect();
    ended(&table, 1);
    assert_eq!(table.frozen.directory().unwrap().groups.len(), 2);
    table.update(NO_TRANSACTION, ids[1500], row(-1500)).unwrap();
    table.delete(NO_TRANSACTION, ids[2500]).unwrap();
    (table, ids)
}

/// Verifies: [DESIGN] (RULES.md D1508) a column store's split cut at row
/// ids that straddle its groups, sorted by a column and not, gives in each
/// morsel, by rows, batches and vetted batches, the rows of its ids alone,
/// those the tree shadows as the tree holds them, every row once. Under a
/// condition its chunks skip, each morsel gives the rows of its ids the
/// condition keeps, and others only as a scan may.
#[test]
fn a_split_at_cuts_clips_the_groups_that_straddle_them() {
    for sorted in [false, true] {
        let (_, files) = files();
        let (table, ids) = straddled(&files, sorted);
        let cuts = [ids[1000], ids[3000], ids[4500]];
        honours(&table, &cuts, (None, &|_| true));
        let below = Conjunction::of(Condition {
            columns: vec![0],
            probe: Probe::Compare { op: CompOp::Lt, value: Value::Exact(Decimal::new(3500, 0)) },
        });
        let keeps = |k: &str| k.parse::<i64>().is_ok_and(|k| k < 3500);
        honours(&table, &cuts, (Some(&below), &keeps));
        // A cut at a group's start straddles none.
        honours(&table, &[ids[2048]], (None, &|_| true));
    }
}

/// Verifies: [DESIGN] (RULES.md D1508) a table of the row store, its rows
/// all in its tree, split at row ids gives each morsel the rows of its ids
/// alone; and the cuts its own split made, given back, cut it the same,
/// each morsel the rows of the morsel of its number.
#[test]
fn a_split_at_its_own_cuts_gives_its_morsels() {
    let (_, files) = files();
    let table = Arc::new(RowTable::create(&files, &TYPES, TableOptions::default()).unwrap());
    let ids: Vec<RowId> = (0..3000).map(|n| table.insert(NO_TRANSACTION, row(n)).unwrap()).collect();
    honours(&table, &[ids[7], ids[1999], ids[2000]], (None, &|_| true));
    for frozen in [false, true] {
        let (owned, _) = if frozen { straddled(&files, false) } else { (Arc::clone(&table), ids.clone()) };
        let split = Arc::clone(&owned).split(NO_TRANSACTION, &[0, 1], None, 700).unwrap();
        let Some(Cuts::Rows(cuts)) = split.cuts() else { panic!("a row table's cuts are its row ids") };
        assert!(!cuts.is_empty(), "cut into several morsels");
        let cut = Arc::clone(&owned).split_at(NO_TRANSACTION, &[0, 1], None, &cuts).unwrap();
        assert_eq!(morsel_keys(&cut, &|_| true), morsel_keys(&split, &|_| true), "frozen {frozen}");
    }
}

/// Verifies: [DESIGN] (RULES.md D1508) MC/DC of the cuts' order: cuts that
/// do not ascend, or a first cut of 0, cut nothing; ascending ones past 0,
/// and none at all, do.
#[test]
fn a_split_at_refuses_cuts_out_of_order() {
    let (_, files) = files();
    let (table, _) = table(&files, 3600, 100);
    let at = |cuts: &[RowId]| Arc::clone(&table).split_at(NO_TRANSACTION, &[0], None, cuts).map(|s| s.morsels());
    assert_eq!(at(&[5, 5]), None, "equal");
    assert_eq!(at(&[9, 5]), None, "descending");
    assert_eq!(at(&[0, 5]), None, "the first at 0");
    assert_eq!(at(&[1, 5]), Some(3));
    assert_eq!(at(&[]), Some(1));
}
