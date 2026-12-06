use super::*;
use std::sync::Arc;

use crate::catalog::{Catalog, MemoryCatalog, QualifiedName, TableDesc};
use crate::engine::rows::{ROW_STORE, RowStore, TableOptions};
use crate::index::{BTREE_METHOD, Probe};
use crate::storage::StorageEngine;
use crate::txn::NO_TRANSACTION;

/// A state with one empty table, `A.E`, of no columns, and no `A.T`.
pub(super) fn state() -> State {
    let desc = state_desc();
    let mut catalog = MemoryCatalog::default();
    catalog.add_table(desc.clone());
    let mut st = State::with_builtins(Box::new(catalog));
    st.storage.insert(Arc::new(desc.name.clone()), Arc::from(RowStore::in_memory(TableOptions::default()).create_table(&desc).unwrap()));
    st
}

fn missing_table() -> QualifiedName {
    QualifiedName { auth: "A".into(), ident: "T".into() }
}

/// A plan of the one row `row`, a table value constructor of its values.
fn one_row(row: Row) -> Plan {
    Plan::Values { rows: vec![row.into_iter().map(Expr::Const).collect()], detail: String::new() }
}

fn code(rows: RowIter) -> Option<Code> {
    rows.collect::<Result<Vec<_>>>().err().map(|e| e.code)
}

/// Verifies: [DESIGN] a plan naming a table or index the state does not
/// have yields SQLCODE -910 rather than panicking (RULES.md R-ERR-1).
#[test]
fn missing_storage_and_indexes_are_reported() {
    let st = Arc::new(state());
    let seq = || Plan::SeqScan {
        watch: crate::physical::Watch::default(),
        table: missing_table(),
        columns: vec![],
        rows: 0,
        cost: 0.0_f64,
        order: vec![],
        backward: false,
        most: None,
        located: false,
    };
    let index = || Plan::IndexScan {
        watch: crate::physical::Watch::default(),
        table: missing_table(),
        index: "I".into(),
        method: BTREE_METHOD.into(),
        probe: Probe::All,
        slots: Vec::new(),
        runs: Vec::new(),
        reverse: false,
        columns: Vec::new(),
        detail: String::new(),
        est: 0.0_f64,
        cost: 0.0_f64,
        covering: false,
        located: false,
        decided: None,
    };
    assert_eq!(code(execute(seq(), &st, NO_TRANSACTION)), Some(Code::Api));
    assert_eq!(code(execute(index(), &st, NO_TRANSACTION)), Some(Code::Api));
    assert_eq!(row_entries(seq(), &st, NO_TRANSACTION).err().map(|e| e.code), Some(Code::Api));
    assert_eq!(row_entries(index(), &st, NO_TRANSACTION).err().map(|e| e.code), Some(Code::Api));
    let product = Plan::Product { left: Box::new(seq()), right: Box::new(seq()), est: 0.0_f64 };
    assert_eq!(code(execute(product, &st, NO_TRANSACTION)), Some(Code::Api));
}

/// Verifies: [DESIGN] RULES.md D38, D31 [X3.135-1986 §8.3 GR3b] a scan
/// planned in an order its table does not give is read and sorted in a
/// work area that spills. With MEMORY.WORK_BYTES at its least, its rows
/// come in order. Runs that cannot be read back fail it (SQLCODE -915),
/// so its rows were written to them.
#[test]
fn a_scan_no_longer_in_order_is_sorted_by_spilling() {
    use crate::catalog::ColumnDesc;
    use crate::spill::testing::{Held, areas};
    use crate::value::{DataType, Decimal, Spelled};
    const ROWS: i128 = 5000;
    for broken in [false, true] {
        let mut st = state();
        st.settings.set("MEMORY.WORK_BYTES", Some(&Value::Exact(Decimal::new(64 << 10, 0)))).unwrap();
        st.work = areas(Some(Arc::new(Held { broken })), usize::MAX);
        let name = QualifiedName { auth: "A".into(), ident: "N".into() };
        let data_type = DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Integer };
        let column =
            ColumnDesc { name: "K".into(), data_type, not_null: false, default: None, domain: None, collation: None, generated: None };
        let desc = TableDesc { name: name.clone(), columns: vec![column], ..state_desc() };
        let table = RowStore::in_memory(TableOptions::default()).create_table(&desc).unwrap();
        for k in 0..ROWS {
            table.insert(NO_TRANSACTION, vec![Value::Exact(Decimal::new(ROWS - k, 0))]).unwrap();
        }
        st.storage.insert(Arc::new(name.clone()), Arc::from(table));
        let plan = Plan::SeqScan {
            watch: crate::physical::Watch::default(),
            table: name,
            columns: vec![0],
            rows: 0,
            cost: 0.0_f64,
            order: vec![0],
            backward: false,
            most: None,
            located: false,
        };
        let read = execute(plan, &Arc::new(st), NO_TRANSACTION).collect::<Result<Vec<Row>>>();
        if broken {
            assert_eq!(read.err().map(|e| e.code), Some(Code::Io), "spilled");
            continue;
        }
        let keys: Vec<String> = read.unwrap().iter().map(|r| r.iter().map(ToString::to_string).collect()).collect();
        assert_eq!(keys, (1..=ROWS).map(|k| k.to_string()).collect::<Vec<_>>());
    }
}

/// The description of `A.E`, of no columns.
fn state_desc() -> TableDesc {
    TableDesc {
        periods: Vec::new(),
        typed: None,
        name: QualifiedName { auth: "A".into(), ident: "E".into() },
        columns: vec![],
        constraints: vec![],
        engine: ROW_STORE.into(),
        options: Vec::new(),
        generation: 0,
        temporary: None,
    }
}

/// Verifies: [DESIGN] RULES.md D775 `row_entries` refuses a plan that
/// is not a table access, whose rows hold no row id, with SQLCODE -910.
#[test]
fn row_entries_needs_a_table_access() {
    let st = Arc::new(state());
    let plan = Plan::Distinct { input: Box::new(one_row(vec![])), est: 0.0_f64, streamed: false };
    assert_eq!(row_entries(plan, &st, NO_TRANSACTION).err().map(|e| e.code), Some(Code::Api));
}

/// Verifies: [DESIGN] a column the row does not have, in an expression, a
/// null predicate, a grouping or a sort key, is SQLCODE -910, not a panic.
#[test]
fn columns_outside_the_row_are_reported() {
    let st = Arc::new(state());
    let row = vec![Value::Null];
    assert_eq!(eval(&Expr::Column(1), &row, &NoSubqueries).err().map(|e| e.code), Some(Code::Api));
    assert_eq!(eval_cond(&Cond::IsNull(Expr::Column(1), false), &row, &NoSubqueries).err().map(|e| e.code), Some(Code::Api));
    let aggregate = Plan::Aggregate {
        groups: vec![1],
        collations: vec![],
        aggs: vec![],
        seeds: vec![],
        detail: String::new(),
        input: Box::new(one_row(row.clone())),
        est: 0.0_f64,
        streamed: false,
        first: None,
    };
    assert_eq!(code(execute(aggregate, &st, NO_TRANSACTION)), Some(Code::Api));
    let keys = vec![SortKey::ascending(1)];
    let sort = Plan::Sort {
        watch: crate::physical::Watch::default(),
        keys,
        detail: String::new(),
        input: Box::new(one_row(vec![Value::Null])),
        most: None,
    };
    assert_eq!(code(execute(sort, &st, NO_TRANSACTION)), Some(Code::Api));
    assert_eq!(code(execute(one_row(row), &st, NO_TRANSACTION)), None, "the row source itself succeeds");
}

/// Verifies: [DESIGN] each executor of one kind of plan, given a plan
/// of another, yields SQLCODE -910 rather than panicking (RULES.md
/// R-ERR-1), and the batch reader takes it for none of its own.
#[test]
fn executors_refuse_a_plan_of_another_kind() {
    let st = Db::from(Arc::new(state()));
    let other = || one_row(vec![Value::Null]);
    let executors: [Opened; 10] = [
        scan::scanned_plan,
        appended,
        sorted_plan,
        scan::indexed,
        filtered,
        grouped,
        distinct_rows,
        projected,
        set::operation,
        system_plan,
    ];
    for run in executors {
        assert_eq!(code(run(other(), &st, NO_TRANSACTION)), Some(Code::Api));
    }
    let distinct = Plan::Distinct { input: Box::new(other()), est: 0.0_f64, streamed: false };
    assert_eq!(code(set::values(distinct, &st, NO_TRANSACTION)), Some(Code::Api));
    assert!(!batch::aggregable(&other(), &st) && batch::distinct_groupable(&other(), &st).is_none());
    assert!(matches!(batch::distinct_grouping(other(), 1_usize), Plan::Values { .. }), "not a DISTINCT: left as it is");
}

/// Verifies: [DESIGN] [ISO/IEC 9075:1992 §3.3.4.1, §6.10 GR5c ii]
/// where no subquery can be, a warning an expression raises is heard
/// only by what holds `Warnings` (`Heard`), and lost to `NoSubqueries`.
/// Neither runs a subquery (SQLCODE -910).
#[test]
fn warnings_are_heard_where_they_are_held() {
    use crate::error::{SqlState, Warnings};
    use crate::logical::{Expr, LogicalPlan, Subquery};
    use crate::value::DataType;
    let cut = Expr::Cast(Box::new(Expr::Const(Value::Char("ABC".into()))), DataType::character(1));
    assert_eq!(eval(&cut, &Vec::new(), &NoSubqueries).unwrap().to_string(), "A");
    let warnings = Warnings::default();
    assert_eq!(eval(&cut, &Vec::new(), &Heard(&warnings)).unwrap().to_string(), "A");
    assert_eq!(warnings.take(), Some(SqlState::STRING_TRUNCATED));
    let plan = LogicalPlan::Scan { table: missing_table(), names: vec![], needed: vec![], located: false };
    let scalar = Expr::Subquery(Arc::new(Subquery::new(plan, vec![])), 0);
    assert_eq!(eval(&scalar, &Vec::new(), &Heard(&warnings)).err().map(|e| e.code), Some(Code::Api));
}
