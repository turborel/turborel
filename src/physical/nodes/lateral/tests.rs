//! Unit tests of the planning of a lateral derived table's query once
//! with slots (RULES.md D1605, R-TEST-2). Each condition of the decision
//! is shown to decide it alone.

use std::sync::Arc;

use super::{calm, keyed};
use crate::db::{Database, Session};
use crate::error::Result;
use crate::functions::{ScalarFunction, ScalarRef};
use crate::logical::{Expr, Slot};
use crate::physical::{PhysicalPlanner, Plan};
use crate::value::{DataType, Value};

/// Schema A, its tables T and U, U keyed by K, a function of SQL and a
/// sequence.
fn database() -> (Database, Session) {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, N INTEGER)
           CREATE TABLE U (K INTEGER NOT NULL, V INTEGER, PRIMARY KEY (K, V))",
    )
    .unwrap();
    let a = db.session("A");
    a.run("CREATE FUNCTION PLUS (X INTEGER) RETURNS INTEGER CONTAINS SQL RETURN X + 1").unwrap();
    a.run("INSERT INTO T VALUES (1, 2), (2, NULL)").unwrap();
    a.run("INSERT INTO U VALUES (1, 10), (1, 11), (2, 20)").unwrap();
    a.commit().unwrap();
    (db, a)
}

/// The physical plan of `sql` in `a`.
fn planned(a: &Session, sql: &str) -> Plan {
    let (st, optimized) = a.optimized(sql).unwrap();
    PhysicalPlanner::new(&st).plan(&optimized)
}

/// Whether the plan of `sql` holds a lateral step.
fn stepped(a: &Session, sql: &str) -> bool {
    format!("{:?}", planned(a, sql)).contains("lateral: Some(Lateral")
}

/// Verifies: [DESIGN] RULES.md D1605. MC/DC of the decision to plan a
/// lateral query once. A pure query probing a key, sorting, limiting and
/// grouping by plain set functions is planned once; one that invokes a
/// routine, one that reads a subquery and one of a union,
/// each alone, are not; and a derived table
/// that references nothing before it is no lateral step.
#[test]
fn a_lateral_query_is_planned_once_only_if_pure_and_of_plain_nodes() {
    let (_db, a) = database();
    let of = |query: &str| format!("SELECT T.K, X.* FROM T, LATERAL ({query}) AS X");
    for query in [
        "SELECT V FROM U WHERE U.K = T.K ORDER BY V DESC FETCH FIRST 1 ROW ONLY",
        "SELECT COUNT(*), MAX(V) FROM U WHERE U.K = T.K",
        "SELECT V FROM U WHERE U.V > T.N",
    ] {
        assert!(stepped(&a, &of(query)), "planned once: {query}");
    }
    for query in [
        "SELECT PLUS(V) FROM U WHERE U.K = T.K",
        "SELECT V FROM U WHERE U.K = T.K AND V > (SELECT MIN(K) FROM T)",
        "SELECT V FROM U WHERE U.K = T.K UNION ALL SELECT V FROM U WHERE U.V = T.N",
    ] {
        assert!(!stepped(&a, &of(query)), "not planned once: {query}");
    }
    assert!(!stepped(&a, "SELECT T.K, X.V FROM T, LATERAL (SELECT V FROM U) AS X"), "no outer reference");
}

/// INTEGER.
fn integer() -> DataType {
    DataType::Exact { precision: crate::value::INTEGER_PRECISION, scale: 0, spelled: crate::value::Spelled::Integer }
}

/// A scalar function for the tests, deterministic if `deterministic`.
struct Plain {
    deterministic: bool,
}

impl ScalarFunction for Plain {
    fn name(&self) -> &'static str {
        "PLAIN"
    }

    fn return_type(&self, _args: &[DataType]) -> Result<DataType> {
        Ok(integer())
    }

    fn call(&self, _args: &[Value]) -> Result<Value> {
        Ok(Value::Null)
    }

    fn deterministic(&self) -> bool {
        self.deterministic
    }
}

/// Verifies: [DESIGN] RULES.md D1605. MC/DC of an expression a worker
/// evaluates alone. A column, a constant, a row slot within the plan's
/// slots and a deterministic call are calm; a slot past them, an outer
/// reference, a call not deterministic, and a calm expression holding
/// any of these, each alone, are not.
#[test]
fn an_expression_is_calm_only_of_row_slots_and_deterministic_calls() {
    let slot = |index| Expr::Dynamic(Slot { index, data_type: integer(), at: 0 });
    let call = |deterministic, args| Expr::Call(ScalarRef(Arc::new(Plain { deterministic })), args);
    for e in [Expr::Column(0), Expr::Const(Value::Null), slot(1), call(true, vec![slot(0)])] {
        assert!(calm(&e, 2), "calm: {e:?}");
    }
    for e in [slot(2), Expr::Outer(0, "K".into()), call(false, Vec::new()), call(true, vec![slot(2)]), Expr::Neg(Box::new(slot(2)))] {
        assert!(!calm(&e, 2), "not calm: {e:?}");
    }
}

/// Verifies: [DESIGN] RULES.md D1605. A query probing a key by an outer
/// value is keyed, so a null of that value runs the serial path, and one
/// that only filters a scan by it is not.
#[test]
fn a_query_probing_by_an_outer_value_is_keyed() {
    let (_db, a) = database();
    let inner = |sql: &str| {
        let shown = planned(&a, sql);
        let Some(u) = unnest(&shown) else { panic!("no lateral: {shown:?}") };
        u.lateral.as_ref().map(|l| keyed(&l.inner, 0))
    };
    assert_eq!(inner("SELECT T.K, X.V FROM T, LATERAL (SELECT V FROM U WHERE U.K = T.K) AS X"), Some(true));
    assert_eq!(inner("SELECT T.K, X.V FROM T, LATERAL (SELECT V FROM U WHERE U.V + 0 > T.N) AS X"), Some(false));
}

/// The first collection derived table of `plan`.
fn unnest(plan: &Plan) -> Option<&crate::logical::Unnest<Plan>> {
    if let Plan::Unnest(u) = plan {
        return Some(u);
    }
    if let Plan::Project { input, .. } | Plan::Filter { input, .. } | Plan::Sort { input, .. } = plan {
        return unnest(input);
    }
    if let Plan::Parallel(p) = plan {
        return unnest(&p.input);
    }
    if let Plan::Counted(c) = plan { unnest(&c.input) } else { None }
}
