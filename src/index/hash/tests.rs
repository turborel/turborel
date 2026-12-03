//! Unit tests of the hash index. They cover equality probes with values of the column's
//! type and not, a comparison with NULL, estimates, counted pairs, entries too
//! long, reopening by locator, a dropped index's pages freed, and a key of
//! many rows read a page at a time (RULES.md R-TEST-1, R-TEST-2).

use super::*;
use crate::index::searched;
use crate::value::Decimal;
use crate::value::Spelled;

const MONEY: DataType = DataType::Exact { precision: 6, scale: 2, spelled: Spelled::Numeric };
const CODE: DataType = DataType::character(3);

fn exact(units: i128, scale: u32) -> Value {
    Value::Exact(Decimal::new(units, scale))
}

fn eq(value: Value) -> Probe {
    Probe::Compare { op: CompOp::Eq, value }
}

/// The rows `probe` finds in `index`, sorted.
fn found(index: &Arc<dyn Index>, probe: &Probe) -> Vec<RowId> {
    let mut rows: Vec<RowId> = searched(index, probe).unwrap().into_iter().map(|(_, row)| row).collect();
    rows.sort_unstable();
    rows
}

/// Verifies: [X3.135-1986 §5.11 GR2, GR3]; [DESIGN] `index/hash.rs`: on a
/// DECIMAL(6,2) column, a value of another scale but equal (10.5), and one
/// of a finer scale (10.555), and an approximate one, find exactly the rows
/// SQL finds equal. On a CHAR(3) column, a string with trailing spaces
/// finds its key, a longer one none. A comparison with NULL finds none.
/// Estimates are exact for one key, an approximate number equal to one
/// included, and count every entry for all.
#[test]
fn probes_find_what_sql_finds_equal() {
    let method = HashMethod::in_memory();
    let money = Arc::<dyn Index>::from(method.create(&[MONEY]).unwrap());
    for (row, units) in (1..).zip([1_050, 1_050, 1_055, 2_000]) {
        money.insert(Key(vec![exact(units, 2)]), row).unwrap();
    }
    assert_eq!(found(&money, &eq(exact(105, 1))), vec![1, 2], "10.5 = 10.50");
    assert_eq!(found(&money, &eq(exact(10_555, 3))), Vec::<RowId>::new(), "10.555 is no DECIMAL(6,2)");
    assert_eq!(found(&money, &eq(Value::Approx(20.0))), vec![4], "20E0 = 20.00");
    assert_eq!(found(&money, &eq(Value::Null)), Vec::<RowId>::new());
    assert_eq!(found(&money, &Probe::All), vec![1, 2, 3, 4]);
    assert_eq!(money.estimate(&eq(exact(1_050, 2))), Some(2));
    assert_eq!(money.estimate(&eq(exact(10_555, 3))), Some(0));
    assert_eq!(money.estimate(&eq(Value::Null)), Some(0));
    assert_eq!(money.estimate(&Probe::All), Some(4));
    assert_eq!(money.estimate(&eq(Value::Approx(20.0))), Some(1), "20E0 has an exact anchor");
    let code = Arc::<dyn Index>::from(method.create(&[CODE]).unwrap());
    code.insert(Key(vec![Value::Char("AB".into())]), 7).unwrap();
    assert_eq!(found(&code, &eq(Value::Char("AB ".into()))), vec![7]);
    assert_eq!(found(&code, &eq(Value::Char("ABCD".into()))), Vec::<RowId>::new());
    let prefix = Probe::Prefix { equal: vec![Value::Char("AB".into())], then: None };
    assert_eq!(found(&code, &prefix), vec![7]);
}

/// Verifies: [DESIGN] `Index`, counted pairs: a pair inserted twice is
/// found once and stays until removed twice; `rows` gives each row once; a
/// key too long for a page is refused (SQLCODE -900).
#[test]
fn pairs_are_counted() {
    let method = HashMethod::in_memory();
    let index = Arc::<dyn Index>::from(method.create(&[CODE]).unwrap());
    let k = Key(vec![Value::Char("K".into())]);
    for row in [1, 1, 2] {
        index.insert(k.clone(), row).unwrap();
    }
    assert_eq!(index.rows(&k).unwrap(), vec![1, 2]);
    assert_eq!(found(&index, &eq(Value::Char("K".into()))), vec![1, 2]);
    index.remove(&k, 1).unwrap();
    assert_eq!(index.rows(&k).unwrap(), vec![1, 2], "one entry of row 1 left");
    index.remove(&k, 1).unwrap();
    index.remove(&k, 9).unwrap();
    assert_eq!(index.rows(&k).unwrap(), vec![2]);
    let long = Arc::<dyn Index>::from(method.create(&[DataType::character(9_000)]).unwrap());
    let refused = long.insert(Key(vec![Value::Char("x".repeat(9_000).into())]), 1).err().map(|e| e.code);
    assert_eq!(refused, Some(Code::Unsupported));
}

/// Verifies: [DESIGN] `IndexMethod::open`, `checkpoint`, `Index::discard`:
/// an index checkpointed is opened again by its locator with its entries;
/// a locator that is no page number is refused (SQLCODE -916); a dropped
/// index's pages are freed when it goes, so its table can be opened no more.
#[test]
fn indexes_reopen_and_are_freed() {
    let method = HashMethod::in_memory();
    let index = Arc::<dyn Index>::from(method.create(&[MONEY]).unwrap());
    for row in 0..500 {
        index.insert(Key(vec![exact(i128::from(row), 0)]), row).unwrap();
    }
    method.checkpoint().unwrap();
    let locator = index.locator();
    let again = Arc::<dyn Index>::from(method.open(&[MONEY], &locator).unwrap().unwrap());
    assert_eq!(found(&again, &eq(exact(123, 0))), vec![123]);
    assert_eq!(method.open(&[MONEY], b"no").err().map(|e| e.code), Some(Code::Corrupt));
    drop(again);
    index.discard();
    drop(index);
    assert!(method.open(&[MONEY], &locator).is_err(), "its meta page is freed");
}

/// Verifies: [DESIGN] RULES.md D34, `Index::discard`: each hash search
/// and key-row stream owns its pages until it is dropped, even without
/// an enclosing catalog snapshot. Regression test (R-TEST-7). The streams
/// held the discarded index only by accident, through a column projection.
#[test]
fn streams_retain_discarded_indexes_until_they_close() {
    for probe in [None, Some(eq(exact(123, 0))), Some(Probe::All)] {
        let method = HashMethod::in_memory();
        let index = Arc::<dyn Index>::from(method.create(&[MONEY]).unwrap());
        let key = Key(vec![exact(123, 0)]);
        for row in 0..1_024 {
            index.insert(key.clone(), row).unwrap();
        }
        let locator = index.locator();
        let rows: RowIds = match probe {
            Some(probe) => Box::new(Arc::clone(&index).search(&probe, KeyOrder::Ascending).map(|entry| entry.map(|(_, row)| row))),
            None => Arc::clone(&index).key_rows(&key),
        };
        index.discard();
        drop(index);
        let mut found = rows.collect::<Result<Vec<_>>>().unwrap();
        found.sort_unstable();
        assert_eq!(found, (0..1_024).collect::<Vec<_>>());
        assert!(method.open(&[MONEY], &locator).is_err(), "the final stream releases the pages");
    }
}

/// Verifies: [DESIGN] RULES.md D25, D34, `Index::locator`: an index opened
/// by the locator a checkpoint takes, its method not checkpointed since it
/// last grew, counts every entry it holds, and none once all are removed;
/// a locator too short to hold its counts is refused (SQLCODE -916).
#[test]
fn indexes_reopen_counting_their_entries() {
    let method = HashMethod::in_memory();
    let index = Arc::<dyn Index>::from(method.create(&[MONEY]).unwrap());
    for row in 0..2_000 {
        index.insert(Key(vec![exact(i128::from(row), 0)]), row).unwrap();
    }
    let again = method.open(&[MONEY], &index.locator()).unwrap().unwrap();
    assert_eq!(again.estimate(&Probe::All), Some(2_000));
    for row in 0..2_000 {
        again.remove(&Key(vec![exact(i128::from(row), 0)]), row).unwrap();
    }
    assert_eq!(again.estimate(&Probe::All), Some(0));
    assert_eq!(method.open(&[MONEY], &[0; 12]).err().map(|e| e.code), Some(Code::Corrupt));
}

/// Verifies: [DESIGN] RULES.md D34, `Index::insert_alone` by default, of
/// `insert` and `rows`: an entry is its key's only one if no other row's
/// holds the key, the same row's other version none.
#[test]
fn an_entry_alone_by_default() {
    let method = HashMethod::in_memory();
    let index = Arc::<dyn Index>::from(method.create(&[MONEY]).unwrap());
    let key = |n: i128| Key(vec![exact(n, 2)]);
    assert!(index.insert_alone(key(1), 10).unwrap());
    assert!(index.insert_alone(key(1), 10).unwrap(), "the same row's other version");
    assert!(!index.insert_alone(key(1), 11).unwrap(), "another row's");
    assert!(index.insert_alone(key(2), 11).unwrap());
}

/// Verifies: [DESIGN] RULES.md D35, `Index::maintenance_due`,
/// `Index::maintain`: an index opened by a locator without key counts has
/// no distinct keys, and asking makes its count due, with no pass; its
/// maintenance then counts them, once. Regression test (R-TEST-7). The
/// first to ask counted them in a pass over every entry, inside planning.
#[test]
fn an_index_opened_without_counts_counts_its_keys_in_maintenance() {
    let method = HashMethod::in_memory();
    let index = Arc::<dyn Index>::from(method.create(&[MONEY]).unwrap());
    for row in 0..300 {
        index.insert(Key(vec![exact(i128::from(row % 3), 0)]), row).unwrap();
    }
    assert!(!index.maintenance_due(), "counted as written");
    assert_eq!(index.maintain().ok(), Some(false));
    let full = index.locator();
    let uncounted = &full[..24];
    let again = method.open(&[MONEY], uncounted).unwrap().unwrap();
    assert!(!again.maintenance_due(), "not yet asked for");
    assert_eq!(again.distinct_keys(), None);
    assert!(again.maintenance_due());
    assert_eq!(again.maintain().ok(), Some(true));
    assert!(!again.maintenance_due());
    assert!(again.distinct_keys().is_some_and(|d| (d - 3.0_f64).abs() < 0.5_f64), "{:?}", again.distinct_keys());
    assert_eq!(again.maintain().ok(), Some(false), "once");
}

/// Verifies: [DESIGN] RULES.md D34, D38, the `Index` contract: a key of
/// more rows than the set keeping them once holds in memory is read a page
/// at a time, by `key_rows`, `search` and `rows` alike, each row once
/// though inserted twice, the set spilling to a work area of the
/// database's meanwhile; a planner's estimate of it is left to the
/// planner, past the entries it counts, and exact of a key of few.
#[test]
fn a_key_of_many_rows_is_read_a_page_at_a_time() {
    let method = HashMethod::in_memory();
    let budget = MemoryBudget::new(256 << 20);
    *lock_builtin(&method.work) = Some(Arc::new(WorkAreas::new(Arc::clone(&budget))));
    let index = Arc::<dyn Index>::from(method.create(&[DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Integer }]).unwrap());
    let key = |n: i128| Key(vec![exact(n, 0)]);
    let rows = 100_000_u64;
    for row in 0..rows {
        index.insert(key(7), row).unwrap();
        // A second version of the row, under the same key.
        index.insert(key(7), row).unwrap();
    }
    index.insert(key(8), 1).unwrap();
    let mut streamed = Arc::clone(&index).key_rows(&key(7));
    let mut seen: Vec<RowId> = streamed.by_ref().take(90_000).collect::<Result<_>>().unwrap();
    assert!(budget.reserved() > 0, "the set has spilled to a work area");
    seen.extend(streamed.collect::<Result<Vec<_>>>().unwrap());
    seen.sort_unstable();
    assert_eq!(seen, (0..rows).collect::<Vec<_>>(), "each once");
    assert_eq!(found(&index, &eq(exact(7, 0))).len(), 100_000_usize, "search alike");
    assert_eq!(index.rows(&key(7)).unwrap().len(), 100_000_usize, "rows alike");
    assert_eq!(index.estimate(&eq(exact(7, 0))), None, "left to the planner");
    assert_eq!(index.estimate(&eq(exact(8, 0))), Some(1));
    assert_eq!(budget.reserved(), 0, "the spill given back");
}

// Unit tests of an insert whose read fails (RULES.md R-TEST-1).
mod failing;

// Unit tests of entries cut into parts by their hashes reversed and their
// rows (RULES.md D1572).
mod cut;
// Unit tests of a key that many rows share, its look ups and its mending
// after a crash (RULES.md D2751).
mod hot;
