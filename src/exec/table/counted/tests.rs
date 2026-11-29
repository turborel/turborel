//! Unit tests of a grouping by no column counted of a table's groups
//! (RULES.md D1391). COUNT(*) and COUNT of a grouping column give the
//! counts the groups' rows give, of nulls and of no group, and any other
//! set function or argument is left to the rows. A statement's
//! COUNT(DISTINCT) of no GROUP BY on several threads gives what its rows
//! give.

use std::collections::HashSet;

use super::*;
use crate::db::{Database, Session};
use crate::functions::Registry;
use crate::logical::Expr;
use crate::physical::{PhysicalPlanner, Seen};
use crate::value::{DataType, Decimal, Spelled, Value};

/// A call of `name` of the `column`th grouping column, or of rows if
/// none.
fn call(name: &str, column: Option<usize>) -> AggCall {
    let integer = DataType::Exact { precision: 10, scale: 0, spelled: Spelled::Integer };
    let func = Registry::with_set_functions().aggregate(name).unwrap();
    let result = func.0.result_type(column.map(|_| integer)).unwrap();
    AggCall { func, arg: column.map(Expr::Column), distinct: false, result, filter: None, distribution: None, label: name.to_owned() }
}

/// The integer `n`, or null.
fn int(n: Option<i128>) -> Value {
    n.map_or(Value::Null, |n| Value::Exact(Decimal::new(n, 0)))
}

/// A table of keys of two columns, computing nothing, of the groups of
/// `keys`, the `g`th first at row `10 + g`.
fn first(keys: &[(Option<i128>, Option<i128>)]) -> GroupTable {
    let seed = Seed::fixed(0x5EED);
    let mut table = GroupTable::new(2, &[], &seed, usize::MAX);
    for (g, &(x, y)) in keys.iter().enumerate() {
        let key = [int(x), int(y)];
        table.found_or_made(hash_values(&seed, &key), Key::Values(&key), u64::try_from(g).unwrap().saturating_add(10));
    }
    table
}

/// Verifies: [DESIGN] (RULES.md D1391) Of a table's groups, COUNT(*) is how many
/// it holds and COUNT of a grouping column how many are not null in it, a column
/// of nulls alone giving 0, beside each other in one group numbered by the first
/// group's first row; of no group no group is made; and another set function, an
/// argument past the grouping columns or an expression's is left to the rows,
/// nothing made.
#[test]
fn counts_of_a_table_s_groups_are_those_of_their_rows() {
    let seed = Seed::fixed(3);
    let keys = [(Some(1), Some(4)), (Some(2), None), (None, Some(5)), (Some(3), Some(6)), (None, None)];
    let aggs = [call("COUNT", None), call("COUNT", Some(0)), call("COUNT", Some(1)), call("COUNT", None)];
    let taken = [Taken::Count, Taken::Column(0), Taken::Column(1), Taken::Count];
    let counted = first(&keys).counted_of((&taken, &aggs), &seed).unwrap();
    let shown = |table: &GroupTable| format!("{:?}", table.finished().unwrap());
    assert_eq!(shown(&counted), format!("{:?}", [(10_u64, [int(Some(5)), int(Some(3)), int(Some(3)), int(Some(5))])]));
    let nulls = first(&[(None, Some(1)), (None, Some(2))]).counted_of((&taken[1..3], &aggs[1..3]), &seed).unwrap();
    assert_eq!(shown(&nulls), format!("{:?}", [(10_u64, [int(Some(0)), int(Some(2))])]), "a column of nulls alone");
    let none = first(&[]).counted_of((&taken, &aggs), &seed).unwrap();
    assert!(none.finished().unwrap().is_empty(), "no group of no group");
    let table = first(&keys);
    assert!(table.counted_of((&[Taken::Column(1)], &[call("SUM", Some(1))]), &seed).is_none(), "SUM");
    assert!(table.counted_of((&[Taken::Column(2)], &[call("COUNT", Some(2))]), &seed).is_none(), "past the grouping columns");
    assert!(table.counted_of((&[Taken::Kept(0)], &[call("COUNT", Some(0))]), &seed).is_none(), "a value kept");
}

/// Sets `name` of `db` to `value`.
fn set(db: &Database, name: &str, value: i128) {
    db.set_setting(name, &Value::Exact(Decimal::new(value, 0))).unwrap();
}

/// Rows of T.
const ROWS: i64 = 24_000;

/// T, kept by column, of `ROWS` rows of K, X an integer of K null every
/// seventh row, and S a text of K null every fifth; with the values of X
/// and of S its rows hold, nulls apart. Any grouping of it may run on
/// three threads.
fn table() -> (Database, Session, HashSet<i64>, HashSet<String>) {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER NOT NULL, X INTEGER, S VARCHAR(8)) USING columnstore").unwrap();
    let a = db.session("A");
    let x = |k: i64| (k.rem_euclid(7) != 0).then(|| k.rem_euclid(997));
    let s = |k: i64| (k.rem_euclid(5) != 0).then(|| format!("s{}", k.rem_euclid(1301)));
    let row = |k: i64| {
        let x = x(k).map_or_else(|| "NULL".to_owned(), |v| v.to_string());
        format!("({k}, {x}, {})", s(k).map_or_else(|| "NULL".to_owned(), |v| format!("'{v}'")))
    };
    for from in (0..ROWS).step_by(1000) {
        let rows = (from..from.saturating_add(1000)).map(row);
        a.run(&format!("INSERT INTO T VALUES {}", rows.collect::<Vec<_>>().join(", "))).unwrap();
    }
    a.commit().unwrap();
    db.maintain().unwrap();
    set(&db, "EXECUTOR.MORSEL_ROWS", 1000);
    set(&db, "EXECUTOR.WORKERS", 3);
    set(&db, "EXECUTOR.DEGREE", 3);
    set(&db, "EXECUTOR.PARALLEL_MIN_ROWS", 0);
    let (xs, ss) = ((0..ROWS).filter_map(x).collect(), (0..ROWS).filter_map(s).collect());
    (db, a, xs, ss)
}

/// The one row of `sql`, each value as text, and its plan with its parts marked to run on several threads, as a statement's are.
fn one_row(a: &Session, sql: &str) -> (Vec<String>, String) {
    let (st, optimized) = a.optimized(sql).unwrap();
    let planned = PhysicalPlanner::new(&st).plan(&optimized);
    let parallel = format!("{:?}", crate::physical::parallel::parallel(&st, &Seen::default(), planned));
    let mut rows = a.open_cursor(sql).unwrap();
    let row = rows.fetch().unwrap().unwrap();
    assert!(rows.fetch().unwrap().is_none(), "one row: {sql}");
    (row.iter().map(ToString::to_string).collect(), parallel)
}

/// Verifies: [DESIGN] (RULES.md D1391, D1219) COUNT(DISTINCT) of no GROUP
/// BY on three threads gives the count of the values its rows hold, nulls
/// not counted. So it does of integers and of texts, beside COUNT(*) and COUNT of
/// the same column, of rows all null and of no row.
#[test]
fn a_count_of_distinct_values_on_several_threads_is_that_of_its_rows() {
    let (_db, a, xs, ss) = table();
    let rows = ROWS.to_string();
    let (x_rows, s_rows) = ((0..ROWS).filter(|k| k.rem_euclid(7) != 0).count(), (0..ROWS).filter(|k| k.rem_euclid(5) != 0).count());
    let cases: [(&str, Vec<String>); 6] = [
        ("SELECT COUNT(DISTINCT X) FROM T", vec![xs.len().to_string()]),
        ("SELECT COUNT(DISTINCT S) FROM T", vec![ss.len().to_string()]),
        ("SELECT COUNT(DISTINCT X), COUNT(*) FROM T", vec![xs.len().to_string(), rows.clone()]),
        ("SELECT COUNT(*), COUNT(DISTINCT S), COUNT(S) FROM T", vec![rows, ss.len().to_string(), s_rows.to_string()]),
        ("SELECT COUNT(DISTINCT X), COUNT(X) FROM T WHERE MOD(K, 7) = 0", vec!["0".to_owned(), "0".to_owned()]),
        ("SELECT COUNT(DISTINCT S) FROM T WHERE K < 0", vec!["0".to_owned()]),
    ];
    assert!(x_rows > xs.len(), "values repeated");
    for (sql, expected) in cases {
        let (row, plan) = one_row(&a, sql);
        assert_eq!(row, expected, "{sql}");
        assert!(plan.contains("Parallel"), "on several threads: {sql}: {}", plan.chars().take(600).collect::<String>());
    }
}
