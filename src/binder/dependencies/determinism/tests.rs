// Unit tests: the judgment of plans SQL cannot write, of nodes only the
// optimizer makes or no subquery reaches, of the types a choice among
// values shows, and of the depth past which nothing is deterministic
// (RULES.md R-TEST-1). The integration tests (`candidate_keys.rs`) judge
// the subqueries SQL writes.

use super::*;
use crate::catalog::{ColumnDesc, MemoryCatalog, QualifiedName, TableDesc};
use crate::logical::{Limit, MarkJoin, Truth};
use crate::value::types::Field;
use crate::value::{Decimal, Spelled, Value};

/// INTEGER.
fn integer() -> DataType {
    DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Integer }
}

/// A catalog of table `A.T` of an INTEGER K and a VARCHAR N.
fn catalog() -> MemoryCatalog {
    let column = |name: &str, data_type: DataType| ColumnDesc {
        name: name.into(),
        data_type,
        not_null: false,
        default: None,
        domain: None,
        collation: None,
        generated: None,
    };
    let mut catalog = MemoryCatalog::default();
    catalog.add_table(TableDesc {
        periods: Vec::new(),
        typed: None,
        name: QualifiedName { auth: "A".into(), ident: "T".into() },
        columns: vec![column("K", integer()), column("N", DataType::varying(9))],
        constraints: Vec::new(),
        engine: "ROW".into(),
        options: Vec::new(),
        generation: 0,
        temporary: None,
        span: 0,
    });
    catalog
}

/// A scan of `A.T`.
fn scan() -> LogicalPlan {
    LogicalPlan::Scan {
        table: QualifiedName { auth: "A".into(), ident: "T".into() },
        names: vec!["K".into(), "N".into()],
        needed: vec![],
        located: false,
    }
}

/// Whether a scalar subquery of `plan` is deterministic.
fn judged(plan: LogicalPlan) -> bool {
    deterministic(&Expr::Subquery(std::sync::Arc::new(Subquery::new(plan, vec![])), 0), &catalog())
}

/// The plan of `input`'s column `c` alone.
fn column(c: usize, input: LogicalPlan) -> LogicalPlan {
    LogicalPlan::Project { exprs: vec![Expr::Column(c)], input: Box::new(input) }
}

/// Verifies: [EXTENSION] [ISO/IEC 9075-2:2023 §9.16 SR1ab, SR1ac, SR1f
/// NOTE 379] a character string, a distinct or structured type and a
/// zoned timestamp are told apart only by a choice among values not
/// distinct, an INTEGER and a timestamp of no zone not; a row, array or
/// multiset is based on such a type if a field or an element is, to any
/// depth.
#[test]
fn the_types_a_choice_shows() {
    let zoned = DataType::Timestamp { precision: 6, zoned: true };
    assert!(chosen_type(&DataType::varying(3)) && chosen_type(&zoned));
    assert!(!chosen_type(&integer()) && !chosen_type(&DataType::Timestamp { precision: 6, zoned: false }));
    let field = |data_type: DataType| Field { name: "F".into(), data_type, unnamed: false };
    let deep = DataType::multiset(DataType::row(vec![field(integer()), field(DataType::array(DataType::character(1), 2))]));
    assert!(based_on_chosen(&deep) && !chosen_type(&deep));
    assert!(!based_on_chosen(&DataType::row(vec![field(DataType::array(integer(), 2))])));
}

/// Verifies: [EXTENSION] [ISO/IEC 9075-2:2023 §9.16 SR1, SR1ag, SR1r]
/// of nodes the optimizer makes, a mark join is judged by its conditions
/// and operands; UNION ALL of a character string is deterministic, UNION
/// of it is not; a table value constructor is judged by its expressions;
/// a recursive query's work table and OFFSET are not deterministic.
#[test]
fn nodes_no_subquery_writes_are_judged() {
    let mark = |cond: Cond| LogicalPlan::MarkJoin(Box::new(MarkJoin { cond, compared: None, left: scan(), right: scan() }));
    assert!(judged(mark(Cond::Const(Truth::True))));
    let drawn =
        Cond::Value(Expr::Subquery(std::sync::Arc::new(Subquery::new(LogicalPlan::WorkTable { member: 0, names: vec![] }, vec![])), 0));
    assert!(!judged(mark(drawn)), "of a work table");
    let set = |all: bool| LogicalPlan::SetOp {
        op: SetOp::Union,
        all,
        compared: None,
        left: Box::new(column(1, scan())),
        right: Box::new(column(1, scan())),
    };
    assert!(judged(set(true)) && !judged(set(false)));
    let one = Expr::Const(Value::Exact(Decimal::new(1, 0)));
    assert!(judged(LogicalPlan::Values { rows: vec![vec![one.clone()]], types: vec![integer()] }));
    let limit = Limit { offset: Some(one), fetch: None };
    assert!(!judged(LogicalPlan::Limit { limit, input: Box::new(scan()) }));
}

/// Verifies: [EXTENSION] [ISO/IEC 9075-2:2023 §9.16 SR1] RULES.md R-CF-6:
/// an expression nested to `MAX_JUDGED_DEPTH` levels is judged; one nested
/// deeper is taken as possibly non-deterministic, not judged further.
#[test]
fn past_the_depth_nothing_is_deterministic() {
    let nested = |depth: usize| (1..depth).fold(Expr::Column(0), |e, _| Expr::Neg(Box::new(e)));
    assert!(deterministic(&nested(MAX_JUDGED_DEPTH), &catalog()));
    assert!(!deterministic(&nested(MAX_JUDGED_DEPTH.saturating_add(1)), &catalog()));
}
