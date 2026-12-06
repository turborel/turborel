//! Unit tests of direct range reads. A plan of one range of an index,
//! under filters, projections, a sort, FETCH FIRST or set functions, is
//! one and gives the rows and errors its plan gives through the executor,
//! and any other plan is none (RULES.md R-TEST-1).

use std::sync::Arc;

use super::{At, MOST_HELD, RangeRead};
use crate::db::{Database, Session, State};
use crate::error::Result;
use crate::exec::{Runner, execute};
use crate::physical::{PhysicalPlanner, Plan};
use crate::storage::Row;
use crate::threads::JobPolicy;
use crate::txn::NO_TRANSACTION;

/// A database of `A.T` (W, D, K, N, V, S), its primary key (W, D, K), of
/// 120 rows of each of 20 districts, N null of every seventh and S one of
/// thirteen names, with an index by name, `A.U` (K, V) with no index, and
/// `A.P` (W, K, NAME, Q), its primary key (W, K), of 601 rows a W. Its
/// jobs run only when asked, so each plan is made by the statistics a test
/// gathers and never by those of a pass on another thread (RULES.md D3200).
fn filled() -> (Database, Session) {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE T (W INTEGER NOT NULL, D INTEGER NOT NULL, K INTEGER NOT NULL, N INTEGER, V DECIMAL(8,2), S VARCHAR(12),
             PRIMARY KEY (W, D, K))
           CREATE TABLE U (K INTEGER, V INTEGER)
           CREATE TABLE P (W INTEGER NOT NULL, K INTEGER NOT NULL, NAME VARCHAR(12), Q INTEGER, PRIMARY KEY (W, K))",
    )
    .unwrap();
    let a = db.session("A");
    for w in 1..=2_i64 {
        for d in 1..=10_i64 {
            let row = |k: i64| {
                let n = if k % 7 == 0 { "NULL".to_owned() } else { (k % 5).to_string() };
                format!("({w}, {d}, {k}, {n}, {}.50, 'S{}')", k.saturating_mul(d), k % 13)
            };
            let rows: Vec<String> = (1..=120_i64).map(row).collect();
            a.run(&format!("INSERT INTO T VALUES {}", rows.join(", "))).unwrap();
        }
    }
    a.run("INSERT INTO U VALUES (1, 1), (2, 2)").unwrap();
    for w in 1..=2_i64 {
        let rows: Vec<String> = (0..=600_i64).map(|k| format!("({w}, {k}, 'P{k}', {})", k % 9)).collect();
        a.run(&format!("INSERT INTO P VALUES {}", rows.join(", "))).unwrap();
    }
    a.commit().unwrap();
    a.run("CREATE INDEX T_S ON T (W, D, S, K)").unwrap();
    a.commit().unwrap();
    (db, a)
}

/// The state `sql` is planned in, and its physical plan.
fn planned(s: &Session, sql: &str) -> (Arc<State>, Plan) {
    let (st, optimized) = s.optimized(sql).unwrap();
    let plan = PhysicalPlanner::new(&st).plan(&optimized);
    (st, plan)
}

/// Rows, or their error's SQLSTATE, as text.
fn shown(rows: Result<Vec<Row>>) -> Vec<String> {
    match rows {
        Ok(rows) => rows.iter().map(|r| r.iter().map(ToString::to_string).collect::<Vec<_>>().join("|")).collect(),
        Err(e) => vec![format!("error {}", e.sqlstate().as_str())],
    }
}

/// What `sql` gives through the executor, and read direct, if its plan is
/// a direct read, either all its rows or the first `limit`.
fn both(s: &Session, sql: &str, limit: Option<usize>) -> (Vec<String>, Option<Vec<String>>) {
    let (st, plan) = planned(s, sql);
    let range = RangeRead::of(&plan, &st);
    let runner = Runner::new(&st, NO_TRANSACTION);
    let at = At { st: &st, tx: NO_TRANSACTION, values: &[], subqueries: &runner };
    let unread = || panic!("{sql} read nothing direct: {plan:?}");
    let direct = range.map(|range| shown(range.rows(&at, limit).map(|rows| rows.unwrap_or_else(unread))));
    let rows = execute(plan, &st, NO_TRANSACTION);
    let through = match limit {
        Some(n) => rows.take(n).collect::<Result<Vec<Row>>>(),
        None => rows.collect::<Result<Vec<Row>>>(),
    };
    (shown(through), direct)
}

/// Verifies: [DESIGN] RULES.md D930. A plan of one range of an index is a
/// direct read, and gives the rows its plan gives through the executor,
/// in their order. That holds of a range alone and reversed, bounded on
/// its next column, filtered beside it, projected to columns, to one twice
/// and to values computed, its first rows after an offset, sorted by a
/// column the index does not order, and its set functions, DISTINCT and
/// filtered ones among them, of many rows, of one and of none. It holds of
/// its first rows of values that could raise, read on to the range's end.
#[test]
fn a_range_of_an_index_is_read_as_its_plan_reads() {
    let (_db, a) = filled();
    let queries = [
        "SELECT * FROM T WHERE W = 1 AND D = 3",
        "SELECT K, V FROM T WHERE W = 1 AND D = 3 ORDER BY K DESC",
        "SELECT K, S, K FROM T WHERE W = 2 AND D = 4 AND K >= 30 AND K < 41",
        "SELECT K, N FROM T WHERE W = 2 AND D = 4 AND K > 100 AND N = 2",
        "SELECT K + 1, V * 2, S || 'x' FROM T WHERE W = 1 AND D = 1 AND K <= 4",
        "SELECT K, V FROM T WHERE W = 1 AND D = 5 ORDER BY K OFFSET 3 ROWS FETCH FIRST 4 ROWS ONLY",
        "SELECT K FROM T WHERE W = 1 AND D = 5 AND N = 1 ORDER BY K DESC FETCH FIRST 1 ROW ONLY",
        "SELECT K, N, V FROM T WHERE W = 1 AND D = 2 AND K < 40 ORDER BY N DESC, V",
        "SELECT K, N FROM T WHERE W = 1 AND D = 2 AND K < 9 ORDER BY N, K DESC FETCH FIRST 5 ROWS ONLY",
        "SELECT K FROM T WHERE W = 1 AND D = 2 AND S = 'S4' ORDER BY K",
        "SELECT COUNT(*), COUNT(N), SUM(V), MIN(K), MAX(S), AVG(N) FROM T WHERE W = 1 AND D = 7",
        "SELECT COUNT(DISTINCT N) FROM T WHERE W = 2 AND D = 7 AND K > 112",
        "SELECT COUNT(*) FILTER (WHERE N > 2), SUM(V) FILTER (WHERE K < 10) FROM T WHERE W = 2 AND D = 8",
        "SELECT COUNT(S), MIN(K) FROM T WHERE W = 1 AND D = 9 AND S = 'S12'",
        "SELECT MIN(K) FROM T WHERE W = 1 AND D = 9 AND K > 119",
        "SELECT COUNT(*), SUM(V), MIN(K) FROM T WHERE W = 1 AND D = 9 AND K > 120",
        "SELECT COUNT(*) FROM T WHERE W = 3 AND D = 1",
        "SELECT K FROM T WHERE W = 3 AND D = 1",
        "SELECT N, COUNT(*), MAX(K) FROM T WHERE W = 1 AND D = 3 AND K <= 8 GROUP BY N",
        "SELECT S, SUM(V) FROM T WHERE W = 1 AND D = 3 AND K <= 8 AND S < 'S3' GROUP BY S",
        "SELECT 600 / K FROM T WHERE W = 1 AND D = 5 FETCH FIRST 3 ROWS ONLY",
    ];
    for sql in queries {
        let (through, direct) = both(&a, sql, None);
        assert_eq!(direct.unwrap_or_else(|| panic!("{sql} is read direct")), through, "{sql}");
    }
    assert_eq!(both(&a, queries[13], None).0, ["9|12"]);
    assert_eq!(both(&a, queries[15], None).0, ["0|NULL|NULL"]);
    assert_eq!(both(&a, queries[6], None).0, ["116"]);
}

/// The rows of `plan`, planned in `st`, through the executor, and read
/// direct if it is a direct read, either all its rows or the first
/// `limit`.
fn both_of((st, plan): (Arc<State>, Plan), limit: Option<usize>) -> (Vec<String>, Option<Vec<String>>) {
    let runner = Runner::new(&st, NO_TRANSACTION);
    let at = At { st: &st, tx: NO_TRANSACTION, values: &[], subqueries: &runner };
    let direct = RangeRead::of(&plan, &st).map(|range| shown(range.rows(&at, limit).map(|rows| rows.expect("read direct"))));
    let rows = execute(plan, &st, NO_TRANSACTION).take(limit.unwrap_or(usize::MAX));
    (shown(rows.collect::<Result<Vec<Row>>>()), direct)
}

/// `sql`'s plan, planned in the state it returns, under a DISTINCT that
/// is `streamed` or not.
fn distinct(s: &Session, sql: &str, streamed: bool) -> (Arc<State>, Plan) {
    let (st, plan) = planned(s, sql);
    (st, Plan::Distinct { input: Box::new(plan), est: 1.0_f64, streamed })
}

/// Verifies: [DESIGN] RULES.md D3891, D930 [X3.135-1986 §5.25 GR2,
/// §5.11 GR7]. DISTINCT over one range of an index is a direct read, and
/// gives the rows its plan gives through the executor, in their order.
/// DISTINCT of rows in the order of every column, sorted below it,
/// compares each row with the one before, of one column and of two,
/// ascending and descending, nulls among them, every row alike, and under
/// FETCH FIRST. DISTINCT of rows in no such order holds them, of a few
/// rows, and of more than a direct read holds it reads nothing and leaves
/// the plan to the executor from then on.
#[test]
fn distinct_over_a_range_is_read_as_its_plan_reads() {
    let (_db, a) = filled();
    let sorted = [
        "SELECT S FROM T WHERE W = 1 AND D = 3 AND K BETWEEN 10 AND 109 ORDER BY S",
        "SELECT N, S FROM T WHERE W = 2 AND D = 4 ORDER BY N DESC, S",
        "SELECT W FROM T WHERE W = 1 AND D = 6",
        "SELECT N FROM T WHERE W = 1 AND D = 6 AND K < 20 ORDER BY N",
    ];
    for sql in sorted {
        for limit in [None, Some(3)] {
            let (through, direct) = both_of(distinct(&a, sql, true), limit);
            assert_eq!(direct.unwrap_or_else(|| panic!("{sql} is read direct")), through, "{sql} {limit:?}");
        }
    }
    assert_eq!(both_of(distinct(&a, sorted[0], true), Some(3)).0, ["S0", "S1", "S10"]);
    assert_eq!(both_of(distinct(&a, sorted[2], true), None).0, ["1"]);
    let (through, direct) = both_of(distinct(&a, "SELECT N FROM T WHERE W = 1 AND D = 2 AND K <= 8", false), None);
    assert_eq!((direct.expect("read direct"), through.len()), (through.clone(), 6));
    let (st, plan) = distinct(&a, "SELECT N FROM T WHERE W = 1 AND D = 2", false);
    let range = RangeRead::of(&plan, &st).expect("a direct read");
    let runner = Runner::new(&st, NO_TRANSACTION);
    let at = At { st: &st, tx: NO_TRANSACTION, values: &[], subqueries: &runner };
    assert!(range.holds());
    assert!(range.rows(&at, None).unwrap().is_none(), "more rows than it holds");
    assert_eq!(range.run(&at, &mut |_| Ok(true)).unwrap(), super::Ran::Unread, "the executor's from then on");
    let (alike_st, alike) = distinct(&a, sorted[2], true);
    assert!(!RangeRead::of(&alike, &alike_st).unwrap().holds(), "streamed over a range in its order, it holds nothing");
}

/// Verifies: [DESIGN] RULES.md D930. A direct read asked for its first
/// rows reads no row past them, as the executor pulls no more, so an
/// exception a later row would raise is not raised. Asked for all, it
/// raises that exception as the executor does (SQLSTATE 22012). FETCH
/// FIRST over a projection that can raise reads its input to its end, and
/// raises too [ISO/IEC 9075:1992 §3.3.4.4].
#[test]
fn a_direct_read_raises_what_its_plan_raises_and_reads_no_further() {
    let (_db, a) = filled();
    let divided = "SELECT 10 / (K - 3) FROM T WHERE W = 1 AND D = 1";
    for limit in [Some(0), Some(1), Some(2), Some(3), None] {
        let (through, direct) = both(&a, divided, limit);
        assert_eq!(direct.expect("read direct"), through, "{limit:?}");
    }
    assert_eq!(both(&a, divided, Some(2)).0, ["-5", "-10"]);
    assert_eq!(both(&a, divided, None).0, ["error 22012"]);
    let first = "SELECT 10 / (K - 3) FROM T WHERE W = 1 AND D = 1 FETCH FIRST 2 ROWS ONLY";
    let (through, direct) = both(&a, first, None);
    assert_eq!((direct.expect("read direct"), through.as_slice()), (through.clone(), ["error 22012".to_owned()].as_slice()));
}

/// Verifies: [DESIGN] RULES.md D930, D932. A plan that reads no index,
/// joins a table with no index or by part of a key,
/// keeps a percentage or the peers of its last row, or whose condition or
/// values read a subquery, is no direct read.
#[test]
fn a_plan_of_another_shape_is_no_direct_read() {
    let (_db, a) = filled();
    let others = [
        "SELECT K FROM U WHERE K = 1",
        "SELECT T.K, U.V FROM T, U WHERE W = 1 AND D = 3 AND T.K = U.K",
        "SELECT COUNT(*), SUM(P.Q) FROM T, P WHERE T.W = 1 AND T.D = 9 AND P.W = T.W AND P.K = T.K + 0",
        "SELECT K FROM T WHERE W = 1 AND D = 3 ORDER BY K FETCH FIRST 10 PERCENT ROWS ONLY",
        "SELECT K, N FROM T WHERE W = 1 AND D = 3 ORDER BY N FETCH FIRST 2 ROWS WITH TIES",
        "SELECT K FROM T WHERE W = 1 AND D = 3 AND K = (SELECT MAX(K) FROM U)",
        "SELECT K, (SELECT MAX(V) FROM U) FROM T WHERE W = 1 AND D = 3",
    ];
    for sql in others {
        let (st, plan) = planned(&a, sql);
        assert!(RangeRead::of(&plan, &st).is_none(), "{sql}: {plan:?}");
    }
}

/// Verifies: [DESIGN] RULES.md D930, D931. A direct read says whether its
/// plan can raise an exception, and whether it holds every row before it
/// gives one, as a cursor of it is read at OPEN by. It counts its
/// search and entries for its index as the scan does (D522).
#[test]
fn a_direct_read_says_how_a_cursor_reads_it_and_counts_its_entries() {
    let (_db, a) = filled();
    let said = |sql: &str| {
        let (st, plan) = planned(&a, sql);
        let range = RangeRead::of(&plan, &st).unwrap_or_else(|| panic!("{sql} is read direct"));
        (range.raises(), range.holds())
    };
    assert_eq!(said("SELECT K, V FROM T WHERE W = 1 AND D = 3"), (false, false));
    assert_eq!(said("SELECT K / N FROM T WHERE W = 1 AND D = 3"), (true, false));
    assert_eq!(said("SELECT K, N FROM T WHERE W = 1 AND D = 3 ORDER BY N"), (false, true));
    assert!(said("SELECT COUNT(*) FROM T WHERE W = 1 AND D = 3").1);
    let (st, plan) = planned(&a, "SELECT K, N FROM T WHERE W = 1 AND D = 3 AND K <= 50");
    let range = RangeRead::of(&plan, &st).unwrap();
    let mut scan = &plan;
    while let Plan::Project { input, .. } | Plan::Filter { input, .. } = scan {
        scan = input;
    }
    let Plan::IndexScan { index, .. } = scan else { panic!("an index scan: {plan:?}") };
    let before = st.index_uses[index].totals();
    let runner = Runner::new(&st, NO_TRANSACTION);
    let at = At { st: &st, tx: NO_TRANSACTION, values: &[], subqueries: &runner };
    assert_eq!(range.rows(&at, None).unwrap().unwrap().len(), 50);
    let after = st.index_uses[index].totals();
    assert_eq!((after.0 - before.0, after.1 - before.1), (1, 50), "one search of fifty entries");
}

/// Verifies: [DESIGN] RULES.md D930. A plan kept is run as its direct
/// range read while EXECUTOR.POINT_OPERATIONS is on, and through the
/// executor once it is off.
#[test]
fn point_operations_off_run_a_kept_range_through_the_executor() {
    let (db, a) = filled();
    let (st, plan) = planned(&a, "SELECT K, V FROM T WHERE W = 1 AND D = 3");
    let kept = crate::physical::prepared_plan(plan.clone(), None).unwrap();
    assert!(kept.range(&st).is_some());
    db.set_setting("EXECUTOR.POINT_OPERATIONS", &crate::value::Value::Char("OFF".into())).unwrap();
    let off = db.snapshot().unwrap();
    let off_kept = crate::physical::prepared_plan(plan, None).unwrap();
    assert!(off_kept.range(&off).is_none());
}

/// Verifies: [DESIGN] RULES.md D932. An inner join that probes a whole
/// unique key for each row of a range, or of one row, is a direct read,
/// and gives the rows its plan gives through the executor, which are the pairs
/// projected, filtered by the rest of the condition, counted, a left row
/// with a null for the key pairing with none.
#[test]
fn a_join_by_a_whole_unique_key_is_read_as_its_plan_reads() {
    let (_db, a) = filled();
    let queries = [
        "SELECT T.K, P.NAME, T.S FROM T, P WHERE T.W = 1 AND T.D = 3 AND T.K < 60 AND P.W = T.W AND P.K = T.K",
        "SELECT T.V, P.NAME FROM T, P WHERE T.W = 1 AND T.D = 3 AND T.K = 6 AND P.W = T.W AND P.K = T.N",
        "SELECT T.K, P.K, P.Q FROM T, P WHERE T.W = 2 AND T.D = 2 AND T.K >= 100 AND P.W = T.W AND P.K = T.N AND P.Q < 3",
        "SELECT COUNT(DISTINCT P.K), COUNT(*) FROM T, P
         WHERE T.W = 2 AND T.D = 2 AND T.K >= 60 AND T.K < 68 AND P.W = 2 AND P.K = T.N AND P.Q < 3",
    ];
    for sql in queries {
        let (st, plan) = planned(&a, sql);
        let (through, direct) = both(&a, sql, None);
        assert_eq!(
            direct.unwrap_or_else(|| panic!("{sql} is read direct: {plan:?} {}", RangeRead::of(&plan, &st).is_some())),
            through,
            "{sql}"
        );
    }
}

/// Verifies: [DESIGN] RULES.md D1040. An inner join that probes every
/// column of an index that is not unique pairs a left row with each row
/// of its key, so it is no direct read, which stops at a key's first
/// row, and is the executor's. The same join by a unique index of the
/// same column is one. That holds before the joined tables' statistics
/// are gathered and after. The jobs run only when asked, so the planner
/// sees the one or the other and never a background pass between them.
#[test]
fn a_join_by_a_whole_key_not_unique_pairs_every_row_of_the_key() {
    let (db, a) = filled();
    db.maintain().unwrap();
    a.run("CREATE TABLE M (A INTEGER NOT NULL, B INTEGER NOT NULL)").unwrap();
    let rows: Vec<String> = (0..=1800_i64).map(|b| format!("({}, {b})", b % 600)).collect();
    a.run(&format!("INSERT INTO M VALUES {}", rows.join(", "))).unwrap();
    a.commit().unwrap();
    a.run("CREATE INDEX M_A ON M (A)").unwrap();
    a.commit().unwrap();
    a.run("CREATE TABLE M1 (A INTEGER NOT NULL UNIQUE, B INTEGER NOT NULL)").unwrap();
    a.run("INSERT INTO M1 SELECT A, B FROM M WHERE B < 600").unwrap();
    a.commit().unwrap();
    pairs_by_key(&a);
    db.maintain().unwrap();
    for table in ["A.T", "A.P", "A.M", "A.M1"] {
        db.analyze(table).unwrap();
    }
    pairs_by_key(&a);
}

/// Checks that T's range joined to M by M_A is the executor's, of three
/// rows of each of four keys, and joined to M1 by its unique index is
/// read direct. The key is T.N, so no range of it is carried to M or M1
/// and a hash join of their ranges is never the cheaper plan.
fn pairs_by_key(a: &Session) {
    let sql = "SELECT T.K, M.B FROM T, M WHERE T.W = 1 AND T.D = 3 AND T.K < 5 AND M.A = T.N";
    let (st, plan) = planned(a, sql);
    let mut join = &plan;
    while let Plan::Project { input, .. } | Plan::Filter { input, .. } = join {
        join = input;
    }
    let Plan::IndexJoin { index, .. } = join else { panic!("an index join: {plan:?}") };
    assert_eq!(&**index, "M_A");
    let (through, direct) = both(a, sql, None);
    assert_eq!(through.len(), 12, "three rows of each of four keys: {through:?}");
    assert_eq!(direct, None, "no direct read: {plan:?}");
    assert!(RangeRead::of(&plan, &st).is_none());
    let unique = sql.replace("M.", "M1.").replace(", M ", ", M1 ");
    let (by_executor, by_unique) = both(a, &unique, None);
    let by_unique = by_unique.unwrap_or_else(|| panic!("{unique} is read direct: {:?}", planned(a, &unique).1));
    assert_eq!((by_unique, by_executor.len()), (by_executor.clone(), 4));
}

/// Verifies: [DESIGN] RULES.md D932. A left row with a null for a column
/// of the key probes nothing, as in the join, so the probed index counts
/// a search for each left row with a value alone.
#[test]
fn a_null_key_of_a_direct_join_reads_nothing() {
    let (_db, a) = filled();
    let (st, plan) = planned(&a, "SELECT T.K, P.Q FROM T, P WHERE T.W = 1 AND T.D = 3 AND P.W = T.W AND P.K = T.N");
    let range = RangeRead::of(&plan, &st).expect("read direct");
    let mut join = &plan;
    while let Plan::Project { input, .. } | Plan::Filter { input, .. } = join {
        join = input;
    }
    let Plan::IndexJoin { index, .. } = join else { panic!("an index join: {plan:?}") };
    let before = st.index_uses[&**index].totals();
    let runner = Runner::new(&st, NO_TRANSACTION);
    let at = At { st: &st, tx: NO_TRANSACTION, values: &[], subqueries: &runner };
    assert_eq!(range.rows(&at, None).unwrap().unwrap().len(), 103);
    let after = st.index_uses[&**index].totals();
    assert_eq!((after.0 - before.0, after.1 - before.1), (103, 103), "a search and an entry for each of the 103 rows not null");
}

/// Verifies: [DESIGN] RULES.md D930. A direct read that groups, or keeps
/// the first rows of a sort, holds no more than its bound of rows. A
/// range longer than that reads nothing direct and is the executor's, as
/// are the plan's runs after it. A whole sort gives its rows to the
/// executor's sorter as it reads them, however many.
#[test]
fn a_range_longer_than_a_direct_read_holds_is_left_to_the_executor() {
    let (_db, a) = filled();
    a.run("CREATE TABLE B (W INTEGER NOT NULL, K INTEGER NOT NULL, G INTEGER, PRIMARY KEY (W, K))").unwrap();
    for thousand in 0..12_i64 {
        let rows: Vec<String> =
            (0..1000_i64).map(|k| format!("(1, {}, {})", thousand.saturating_mul(1000).saturating_add(k), k % 7)).collect();
        a.run(&format!("INSERT INTO B VALUES {}", rows.join(", "))).unwrap();
    }
    a.commit().unwrap();
    let read = |sql: &str| {
        let (st, plan) = planned(&a, sql);
        let range = RangeRead::of(&plan, &st).unwrap_or_else(|| panic!("{sql} is read direct"));
        let runner = Runner::new(&st, NO_TRANSACTION);
        let at = At { st: &st, tx: NO_TRANSACTION, values: &[], subqueries: &runner };
        let first = range.rows(&at, None).unwrap().map(|rows| rows.len());
        (first, range.rows(&at, None).unwrap().map(|rows| rows.len()))
    };
    let grouped = |rows: usize| read(&format!("SELECT G, COUNT(*) FROM B WHERE W = 1 AND K < {rows} GROUP BY G"));
    assert_eq!(grouped(MOST_HELD.saturating_add(1)), (None, None), "a row more than a direct read holds, grouped");
    assert_eq!(grouped(MOST_HELD), (Some(7), Some(7)), "as many rows as a direct read holds, grouped");
    assert_eq!(read("SELECT K, G FROM B WHERE W = 1 AND K < 1100 ORDER BY G DESC, K"), (Some(1100), Some(1100)), "a whole sort");
}

/// `plan` with its numbers taken out, leaving the operators, paths and
/// columns.
fn shape(plan: &Plan) -> String {
    format!("{plan:?}").chars().filter(|c| !c.is_ascii_digit()).collect()
}

/// Verifies: [DESIGN] RULES.md D1233. An index-only read is priced by the
/// share of its table's rows every reader sees once collection and the
/// horizon pass the writes made. So a range of T's key read for columns of
/// the key alone is planned as an index-only read just after every zone of
/// T is written, before the maintenance thread settles one again, as it is
/// once it has. Priced by the zones settled at that moment, its rows would
/// be fetched and the table scanned instead.
#[test]
fn an_index_only_read_is_planned_alike_just_after_a_write() {
    let (db, a) = filled();
    db.maintain().unwrap();
    let sql = "SELECT T.W, T.D, T.K FROM T WHERE T.W = 1 AND T.K < 5";
    let settled = shape(&planned(&a, sql).1);
    assert!(settled.contains("IndexScan") && settled.contains("covering: true"), "{settled}");
    a.run("UPDATE T SET N = 0 WHERE K = 1").unwrap();
    a.commit().unwrap();
    assert_eq!(shape(&planned(&a, sql).1), settled);
}
