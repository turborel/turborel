//! Scalar and aggregate function plug-ins `[EXTENSION]`.

use turborel::db::Database;
use turborel::error::{Code, Result, fail};
use turborel::functions::{Accumulator, AggregateFunction, ScalarFunction};
use turborel::params::Params;
use turborel::value::{DataType, Decimal, MAX_EXACT_PRECISION, Spelled, Value};

use crate::common::{code, rows, setup};

/// The scalar function TWICE, of one exact number, whose value is twice
/// it, of its scale; the null value of any other value.
struct Twice;
impl ScalarFunction for Twice {
    fn name(&self) -> &'static str {
        "TWICE"
    }
    fn return_type(&self, args: &[DataType]) -> Result<DataType> {
        match args {
            [DataType::Exact { scale, .. }] => {
                Ok(DataType::Exact { precision: MAX_EXACT_PRECISION, scale: *scale, spelled: Spelled::Numeric })
            }
            _ => fail(Code::SyntaxRule, "TWICE takes one exact number"),
        }
    }
    fn call(&self, args: &[Value]) -> Result<Value> {
        if let Value::Exact(d) = &args[0] {
            return Ok(Value::Exact(d.checked_add(*d)?));
        }
        Ok(Value::Null)
    }
}

/// Replaces the standard COUNT, to show that set functions are plug-ins
/// too. `assertion_changes.rs` uses it to show that an assertion of COUNT
/// so replaced is checked whole.
pub(crate) struct CountTimesTen;

/// `CountTimesTen`'s accumulator, ten more for each row.
struct Acc(i128);
impl AggregateFunction for CountTimesTen {
    fn name(&self) -> &'static str {
        "COUNT"
    }
    fn result_type(&self, _arg: Option<DataType>) -> Result<DataType> {
        Ok(DataType::Exact { precision: MAX_EXACT_PRECISION, scale: 0, spelled: Spelled::Numeric })
    }
    fn accumulator(&self, _r: DataType) -> Box<dyn Accumulator> {
        Box::new(Acc(0))
    }
}
impl Accumulator for Acc {
    fn update(&mut self, _v: &Value) -> Result<()> {
        self.0 += 10;
        Ok(())
    }
    fn finish(&self) -> Result<Value> {
        Ok(Value::Exact(Decimal::new(self.0, 0)))
    }
}

/// `setup()` with the scalar function TWICE registered.
fn with_twice() -> Database {
    let db = setup();
    db.register_scalar_function(Box::new(Twice)).unwrap();
    db
}

/// Verifies: [EXTENSION] RULES.md D36, D45. A call of a registered
/// function is taken while SQL.FUNCTION_CALLS is ON, as it is by default,
/// and is a syntax error while it is OFF. A session's own value, set in
/// SQL, holds for it alone. The database's value holds for every session
/// that sets none. A prepared statement is parsed again once the value it
/// was prepared under changes.
#[test]
fn function_calls_are_a_setting() {
    let db = with_twice();
    let (s, other) = (db.session("APP"), db.session("APP"));
    let sql = "SELECT TWICE(ID) FROM T WHERE ID = 1";
    // On by default.
    assert_eq!(rows(&s, sql), Ok(vec!["2".into()]));
    s.run("SET SQL.FUNCTION_CALLS = 'off'").unwrap();
    assert_eq!(code(&s, sql), Code::Syntax);
    assert_eq!(rows(&other, sql), Ok(vec!["2".into()]), "the session's own");
    let twice = other.prepare(sql).unwrap();
    other.run("SET SQL.FUNCTION_CALLS = 'OFF'").unwrap();
    assert_eq!(other.execute_prepared(&twice, &[]).map(|_| ()).map_err(|e| e.code), Err(Code::Dynamic), "parsed again");
    db.set_setting("SQL.FUNCTION_CALLS", &Value::Char("OFF".into())).unwrap();
    let third = db.session("APP");
    assert_eq!(code(&third, sql), Code::Syntax, "the database's");
    s.run("SET SQL.FUNCTION_CALLS = 'ON'").unwrap();
    assert_eq!(rows(&s, sql), Ok(vec!["2".into()]), "under the session's own");
}

/// Verifies: [EXTENSION] a `ScalarFunction` plug-in is called in value
/// expressions, also inside a set function and a correlated subquery.
#[test]
fn a_scalar_plug_in_is_called_in_expressions() {
    let db = with_twice();
    let s = db.session("APP");
    crate::common::function_calls(&s);
    assert_eq!(rows(&s, "SELECT TWICE(AMT) FROM T WHERE ID = 1"), Ok(vec!["21.00".into()]));
    assert_eq!(rows(&s, "SELECT SUM(TWICE(ID)) FROM T"), Ok(vec!["12".into()]));
    assert_eq!(rows(&s, "SELECT ID FROM T WHERE EXISTS (SELECT * FROM U WHERE TWICE(U.ID) = TWICE(T.ID))"), Ok(vec!["1".into()]));
}

/// Verifies: [EXTENSION] a `ScalarFunction` plug-in refuses argument types it does not take.
#[test]
fn a_scalar_plug_in_checks_its_argument_types() {
    let db = with_twice();
    let s = db.session("APP");
    crate::common::function_calls(&s);
    assert_eq!(code(&s, "SELECT TWICE(NAME) FROM T"), Code::SyntaxRule);
}

/// Verifies: [EXTENSION] [ISO/IEC 9075-2:2023 §9.18 SR10b; §11.51 GR2b]; [DESIGN]
/// RULES.md D53, D69. A routine on the SQL-path is invoked before a plug-in
/// of its name, with function calls taken or not. In a schema whose path
/// has none, the plug-in is called. A name qualified by a schema is never
/// a plug-in's.
#[test]
fn a_routine_is_found_before_a_plug_in() {
    let db = with_twice();
    db.schema("CREATE SCHEMA AUTHORIZATION R CREATE TYPE TWICE AS INTEGER CREATE TABLE W (V TWICE)").unwrap();
    let r = db.session("R");
    r.run("INSERT INTO W VALUES (3)").unwrap();
    assert_eq!(rows(&r, "SELECT V FROM W WHERE V = TWICE(3)"), Ok(vec!["3".into()]), "SQL-86 syntax, the routine");
    crate::common::function_calls(&r);
    assert_eq!(rows(&r, "SELECT V FROM W WHERE V = TWICE(3)"), Ok(vec!["3".into()]), "taken, still the routine");
    let s = db.session("APP");
    crate::common::function_calls(&s);
    assert_eq!(rows(&s, "SELECT TWICE(ID) FROM T WHERE ID = 1"), Ok(vec!["2".into()]), "no routine on APP's path");
    assert_eq!(code(&s, "SELECT APP.TWICE(ID) FROM T"), Code::SyntaxRule);
}

/// Verifies: [EXTENSION] calling a function that is not registered is a syntax rule error.
#[test]
fn an_unregistered_function_is_refused() {
    let db = with_twice();
    let s = db.session("APP");
    crate::common::function_calls(&s);
    assert_eq!(code(&s, "SELECT MISSING(ID) FROM T"), Code::SyntaxRule);
}

/// Verifies: [EXTENSION] an `AggregateFunction` plug-in can replace a standard set function.
#[test]
fn a_set_function_can_be_replaced_by_a_plug_in() {
    let db = setup();
    db.register_aggregate_function(Box::new(CountTimesTen)).unwrap();
    let s = db.session("APP");
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM T"), Ok(vec!["30".into()]));
}

/// Always returns 7 but declares itself not deterministic, so constant
/// folding must leave its calls alone.
struct NonDeterministicConstant;
impl ScalarFunction for NonDeterministicConstant {
    fn name(&self) -> &'static str {
        "SEQ"
    }
    fn return_type(&self, _: &[DataType]) -> Result<DataType> {
        Ok(DataType::Exact { precision: MAX_EXACT_PRECISION, scale: 0, spelled: Spelled::Numeric })
    }
    fn call(&self, _: &[Value]) -> Result<Value> {
        Ok(Value::Exact(Decimal::new(7, 0)))
    }
    fn deterministic(&self) -> bool {
        false
    }
}

/// Verifies: [DESIGN] only deterministic functions are folded.
#[test]
fn only_deterministic_functions_are_folded() {
    let db = setup();
    db.register_scalar_function(Box::new(NonDeterministicConstant)).unwrap();
    db.register_scalar_function(Box::new(Twice)).unwrap();
    let s = db.session("APP");
    crate::common::function_calls(&s);
    let plan = s.explain("SELECT TWICE(2), SEQ(1) FROM T", &Params::new()).unwrap();
    let physical = plan.split("-- physical:").nth(1).unwrap();
    assert!(physical.contains("Project 4, SEQ(1)"), "{plan}");
}

/// A scalar function that only has a name, for registration tests.
struct NamedScalar(&'static str);
impl ScalarFunction for NamedScalar {
    fn name(&self) -> &str {
        self.0
    }
    fn return_type(&self, _: &[DataType]) -> Result<DataType> {
        Ok(DataType::Exact { precision: MAX_EXACT_PRECISION, scale: 0, spelled: Spelled::Numeric })
    }
    fn call(&self, _: &[Value]) -> Result<Value> {
        Ok(Value::Null)
    }
}

/// An aggregate function that only has a name, for registration tests.
struct NamedAggregate(&'static str);
impl AggregateFunction for NamedAggregate {
    fn name(&self) -> &str {
        self.0
    }
    fn result_type(&self, _arg: Option<DataType>) -> Result<DataType> {
        Ok(DataType::Exact { precision: MAX_EXACT_PRECISION, scale: 0, spelled: Spelled::Numeric })
    }
    fn accumulator(&self, _r: DataType) -> Box<dyn Accumulator> {
        Box::new(Acc(0))
    }
}

/// Verifies: [EXTENSION] one name cannot be both a scalar and an aggregate
/// function. The second registration is refused with SQLCODE -910, in either
/// order, and for the built-in set functions too.
///
/// Regression test (R-TEST-7). With F registered as both, `SELECT F(X)`
/// bound F as a scalar but counted it as an aggregate.
#[test]
fn a_name_is_either_scalar_or_aggregate() {
    let db = setup();
    db.register_scalar_function(Box::new(NamedScalar("F"))).unwrap();
    assert_eq!(db.register_aggregate_function(Box::new(NamedAggregate("F"))).map_err(|e| e.code), Err(Code::Api));
    db.register_aggregate_function(Box::new(NamedAggregate("G"))).unwrap();
    assert_eq!(db.register_scalar_function(Box::new(NamedScalar("G"))).map_err(|e| e.code), Err(Code::Api));
    assert_eq!(db.register_scalar_function(Box::new(NamedScalar("COUNT"))).map_err(|e| e.code), Err(Code::Api));
    let s = db.session("APP");
    crate::common::function_calls(&s);
    assert_eq!(rows(&s, "SELECT F(ID) FROM T WHERE ID = 1"), Ok(vec!["NULL".to_owned()]));
}

/// Verifies: [EXTENSION] RULES.md D53. There is one scalar function for each
/// name. A second registration of a name is refused with SQLCODE -910, a
/// standard function's name too, and the first goes on being called.
///
/// Regression test (R-TEST-7). A second registration replaced the first
/// silently, on a running database too, and the standard UPPER as well.
#[test]
fn a_scalar_function_is_not_replaced() {
    let db = with_twice();
    assert_eq!(db.register_scalar_function(Box::new(NamedScalar("TWICE"))).map_err(|e| e.code), Err(Code::Api));
    assert_eq!(db.register_scalar_function(Box::new(NamedScalar("UPPER"))).map_err(|e| e.code), Err(Code::Api));
    let s = db.session("APP");
    crate::common::function_calls(&s);
    assert_eq!(rows(&s, "SELECT TWICE(ID), UPPER('ab') FROM T WHERE ID = 1"), Ok(vec!["2,AB".to_owned()]));
}

/// A function that breaks its contract. It declares CHARACTER(6) and returns
/// ten characters.
struct TooLong;
impl ScalarFunction for TooLong {
    fn name(&self) -> &'static str {
        "LONG"
    }
    fn return_type(&self, _: &[DataType]) -> Result<DataType> {
        Ok(DataType::character(6))
    }
    fn call(&self, _: &[Value]) -> Result<Value> {
        Ok(Value::Char("TENLETTERS".into()))
    }
}

/// Verifies: [X3.135-1986 §8.12 GR6, §7.3 GR3b]; [EXTENSION] a function whose
/// value is longer than its declared type gets a data exception, not a panic,
/// and the failed statement has no effect.
///
/// Regression test (R-TEST-7). Padding the value subtracted past zero and
/// panicked.
#[test]
fn a_value_longer_than_its_declared_type_is_a_data_exception() {
    let db = setup();
    db.register_scalar_function(Box::new(TooLong)).unwrap();
    let s = db.session("APP");
    crate::common::function_calls(&s);
    let update = s.execute("UPDATE T SET NAME = LONG(NAME) WHERE ID = 1", &mut Params::new());
    assert_eq!(update.map_err(|e| e.code), Err(Code::Data));
    assert_eq!(rows(&s, "SELECT NAME FROM T WHERE ID = 1"), Ok(vec!["ANN   ".to_owned()]));
}

/// Verifies: [EXTENSION] an extension aggregate called by name takes exactly
/// one argument.
#[test]
fn extension_aggregates_take_one_argument() {
    let db = setup();
    db.register_aggregate_function(Box::new(NamedAggregate("TALLY"))).unwrap();
    let s = db.session("APP");
    crate::common::function_calls(&s);
    assert_eq!(rows(&s, "SELECT TALLY(ID) FROM T"), Ok(vec!["30".into()]));
    assert_eq!(code(&s, "SELECT TALLY(ID, ID) FROM T"), Code::SyntaxRule);
}

/// Gives the count of its calls so far, this one among them. It raises
/// nothing, and is not deterministic.
struct Tick(std::sync::atomic::AtomicI64);
impl ScalarFunction for Tick {
    fn name(&self) -> &'static str {
        "TICK"
    }
    fn return_type(&self, _: &[DataType]) -> Result<DataType> {
        Ok(DataType::Exact { precision: MAX_EXACT_PRECISION, scale: 0, spelled: Spelled::Numeric })
    }
    fn call(&self, _: &[Value]) -> Result<Value> {
        let calls = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Value::Exact(Decimal::new(i128::from(calls) + 1, 0)))
    }
    fn deterministic(&self) -> bool {
        false
    }
    fn raise_free(&self) -> bool {
        true
    }
}

/// Verifies: [DESIGN] RULES.md D1041. A filter over a derived table's
/// column that is a call of a function not deterministic judges the
/// value the table gave, the call made once a row. Of three rows numbered
/// by their calls, the row whose number is 2 is given as 2. The function
/// raises nothing, so its call alone would let the filter go below.
#[test]
fn a_filter_judges_the_value_a_call_not_deterministic_gave() {
    let db = setup();
    db.register_scalar_function(Box::new(Tick(std::sync::atomic::AtomicI64::new(0)))).unwrap();
    let s = db.session("APP");
    crate::common::function_calls(&s);
    assert_eq!(rows(&s, "SELECT V.R FROM (SELECT TICK(ID) AS R FROM T) AS V WHERE V.R = 2"), Ok(vec!["2".into()]));
}
