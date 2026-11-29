//! Unit tests of the JSON table's private rules.

use super::*;
use crate::json::Scalar;
use crate::json::parse_path;
use crate::value::Value;
use crate::value::datetime::Clocked;

/// Verifies: [ISO/IEC 9075-2:2023 §9.43 GR2a ii; §7.11 GR1e ii 4 A II]
/// An item has a JSON text unless it is or holds an approximate number
/// that is not finite, at any depth.
#[test]
fn chaining_item_has_a_json_text() {
    let string = Item::Scalar(Scalar::from(String::from("x")));
    assert!(has_text(&Item::Null));
    assert!(has_text(&Item::Array(vec![string.clone(), Item::Null])));
    let infinite = Scalar::new(Value::Approx(f64::INFINITY)).map(Item::Scalar).unwrap();
    assert!(!has_text(&infinite));
    let nested = Item::Object(vec![crate::json::Member { key: "a".to_owned(), value: Item::Array(vec![infinite]) }]);
    assert!(!has_text(&nested));
    assert!(has_text(&string));
}

/// Verifies: [DESIGN] a JSON table opened of other than one value for
/// each PASSING argument is refused with SQLCODE -910, as a broken
/// invariant of the binder's, of EMPTY ON ERROR too. A regression test:
/// the values were zipped with the arguments, and those past the shorter
/// list dropped unread.
#[test]
fn a_table_is_opened_of_one_value_for_each_argument() {
    let primitive =
        Primitive { name: None, text: "lax $".to_owned(), path: parse_path("lax $", Clocked::default()).unwrap(), columns: Vec::new() };
    let mut table = JsonTable {
        primitives: vec![primitive],
        nodes: vec![PlanNode::Primitive(0)],
        top: 0,
        passing: vec![("x".to_owned(), false)],
        on_error: TableErrorBehavior::Error,
        width: 0,
    };
    let context = Value::Char("[1]".into());
    for on_error in [TableErrorBehavior::Error, TableErrorBehavior::Empty] {
        table.on_error = on_error;
        for passing in [Vec::new(), vec![Value::Null, Value::Null]] {
            let Err(e) = table.open(&context, &passing) else { panic!("{on_error:?} opened of {passing:?}") };
            assert_eq!(e.sqlcode(), -910_i32);
        }
        assert!(table.open(&context, &[Value::Null]).is_ok());
    }
}
