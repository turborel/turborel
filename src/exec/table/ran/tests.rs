//! Unit tests of a table's set functions fed runs of rows of one group
//! each (RULES.md D1438): the groups and states of rows fed a row at a
//! time, of counts, sums and means, of a function's part, across nulls,
//! and none fed where one function takes no runs.

use std::sync::Arc;

use super::super::states::ran;
use super::super::{GroupTable, Key, Seed, hash_rows};
use crate::exec::Runner;
use crate::exec::batch::{Taken, lanes};
use crate::functions::{AggregateRef, PART_TYPE, Partial, Registry};
use crate::kernels::Portable;
use crate::logical::{AggCall, Expr};
use crate::storage::{Batch, Column, Ints, Mask, Row};
use crate::txn::NO_TRANSACTION;
use crate::value::{DataType, Spelled};

/// The type of a SMALLINT column.
const SMALLINT: DataType = DataType::Exact { precision: 5, scale: 0, spelled: Spelled::Smallint };

/// A call of the built-in set function `name` of the column at `at`, of
/// type SMALLINT, or of rows of none.
fn call(name: &str, at: Option<usize>) -> AggCall {
    let func = Registry::with_set_functions().aggregate(name).unwrap();
    let result = func.0.result_type(at.map(|_| SMALLINT)).unwrap();
    AggCall { func, arg: at.map(Expr::Column), distinct: false, result, filter: None, distribution: None, label: name.to_owned() }
}

/// The part of the call `of`, as the first of two groupings computes it.
fn part(of: &AggCall) -> AggCall {
    let func = AggregateRef(Arc::new(Partial { func: of.func.clone(), result: of.result.clone() }));
    AggCall { func, result: PART_TYPE, ..of.clone() }
}

/// A batch of twelve rows: its key, of the runs 5, 5, 5; 7, 7; 5; 9 four
/// times; 7, 7; and a value, the row's place times three, less ten,
/// null at places 4, 5 and 9, so the run of 5 alone is all null.
fn batch() -> Batch {
    let keys = Ints::new(vec![5, 5, 5, 7, 7, 5, 9, 9, 9, 9, 7, 7], 0, None).with_runs(vec![3, 5, 6, 10, 12]);
    let nulls: Vec<bool> = (0_u32..12_u32).map(|r| [4_u32, 5_u32, 9_u32].contains(&r)).collect();
    let values = Ints::new((0_i64..12_i64).map(|r| r * 3 - 10).collect(), 0, Some(Mask::from_bools(&nulls)));
    Batch { columns: vec![Column::Ints(keys), Column::Ints(values)], rows: 12 }
}

/// The groups of `batch()` by its key, of `aggs` taken as `taken` says,
/// fed by runs if `runs`, else a row at a time, finished and shown; or
/// none if fed by runs where one of them takes none.
fn grouped(aggs: &[AggCall], taken: &[Taken], runs: bool) -> Option<Vec<String>> {
    let db = Arc::new(crate::db::State::with_builtins(Box::new(crate::catalog::MemoryCatalog::default())));
    let runner = Runner::new(&db, NO_TRANSACTION);
    let (batch, seed) = (batch(), Seed::fixed(0x5A1E));
    let mut table = GroupTable::new(1, aggs, &seed, usize::MAX);
    let mut hashes = Vec::new();
    hash_rows(&batch, (&[0], None), (&seed, &Portable), &mut hashes);
    if runs {
        if !table.takes_runs(&batch, taken) {
            return None;
        }
        let ends = [3_usize, 5, 6, 10, 12];
        let mut from = 0_usize;
        let mut each = Vec::new();
        for &end in &ends {
            let g = table.found_or_made(hashes.get(from).copied().unwrap(), Key::Row(&batch, &[0], from), u64::try_from(from).unwrap());
            each.push(ran(g, (from, end)));
            from = end;
        }
        table.feed_runs(&each, &batch, taken, &runner).unwrap();
    } else {
        for (n, &hash) in hashes.iter().enumerate() {
            let g = table.found_or_made(hash, Key::Row(&batch, &[0], n), u64::try_from(n).unwrap());
            table.take(g, (n, n));
        }
        let fed = lanes(taken, &batch, None);
        table.feed(&batch, (taken, &fed), (&mut Row::new(), &runner)).unwrap();
    }
    Some(table.finished().unwrap().iter().map(|group| format!("{group:?}")).collect())
}

/// Verifies: [DESIGN] RULES.md D1438, D1392 [X3.135-1986 §5.8 GR1, GR4b]:
/// counts of rows and of values, sums and means of integers, and the
/// parts of a sum and of a mean, fed a run of rows of one group at a time,
/// are those fed a row at a time: of a group whose runs come apart, of a
/// run of values all null, whose sum takes no value. Where one function, the greatest value,
/// takes no runs, none is fed so.
#[test]
fn runs_fed_whole_are_the_rows_fed_one_at_a_time() {
    let (sum, avg) = (call("SUM", Some(1)), call("AVG", Some(1)));
    let aggs = [call("COUNT", None), sum.clone(), avg.clone(), call("COUNT", Some(1)), part(&sum), part(&avg)];
    let taken = [Taken::Count, Taken::Column(1), Taken::Column(1), Taken::Column(1), Taken::Column(1), Taken::Column(1)];
    let by_rows = grouped(&aggs, &taken, false).unwrap();
    assert_eq!(by_rows.len(), 3, "{by_rows:?}");
    assert_eq!(grouped(&aggs, &taken, true), Some(by_rows), "fed by runs");
    let summed = [call("SUM", Some(1))];
    let alone = grouped(&summed, &[Taken::Column(1)], true).unwrap();
    assert_eq!(Some(alone), grouped(&summed, &[Taken::Column(1)], false), "a sum alone");
    let with_max = [call("COUNT", None), call("MAX", Some(1))];
    assert_eq!(grouped(&with_max, &[Taken::Count, Taken::Column(1)], true), None, "the greatest value takes no runs");
}
