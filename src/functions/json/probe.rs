//! \[EXTENSION\] What an index reads of a call of an SQL/JSON query
//! operator, or of JSON_CONTAINS (`ScalarFunction::json_probe`, RULES.md
//! D34). It reads the operator, its parsed path, the names of its PASSING
//! arguments, its returned type and what its error and empty behaviours
//! do. A call holds its path inside the function, so `JSON_EXISTS(doc,
//! 'lax $.a')` is a call of one argument. This lets the planner and an
//! index read that path without knowing the function's own type.

use super::{JsonCall, JsonOperation, ValueSlot};
use crate::json::{ExistsBehavior, Path, QueryBehavior};
use crate::value::DataType;

impl JsonCall {
    /// \[EXTENSION\] The call as an index reads it.
    pub fn probe(&self) -> JsonProbe<'_> {
        let (operator, returning, on_error, empty_null) = match &self.operation {
            JsonOperation::Exists(behavior) => {
                let on_error = match behavior {
                    ExistsBehavior::Error => OnError::Raised,
                    ExistsBehavior::False | ExistsBehavior::Unknown => OnError::Null,
                    ExistsBehavior::True => OnError::Value,
                };
                (JsonOperator::Exists, None, on_error, true)
            }
            JsonOperation::Value { returning, on_empty, on_error } => {
                (JsonOperator::Value, Some(returning), slot_error(*on_error), *on_empty == ValueSlot::Null)
            }
            JsonOperation::Query { returning, on_empty, on_error, .. } => {
                (JsonOperator::Query, Some(returning), query_error(*on_error), *on_empty == QueryBehavior::Null)
            }
        };
        JsonProbe { operator, path: Some(&self.path), passing: &self.passing, returning, on_error, empty_null }
    }
}

/// What a JSON_VALUE ON ERROR does.
fn slot_error(slot: ValueSlot) -> OnError {
    match slot {
        ValueSlot::Error => OnError::Raised,
        ValueSlot::Null => OnError::Null,
        ValueSlot::Default => OnError::Value,
    }
}

/// What a JSON_QUERY ON ERROR does.
fn query_error(behavior: QueryBehavior) -> OnError {
    match behavior {
        QueryBehavior::Error => OnError::Raised,
        QueryBehavior::Null => OnError::Null,
        QueryBehavior::EmptyArray | QueryBehavior::EmptyObject => OnError::Value,
    }
}

/// The operator a call is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonOperator {
    /// [ISO/IEC 9075-2:2023 §8.23] JSON_EXISTS.
    Exists,
    /// [ISO/IEC 9075-2:2023 §6.28] JSON_VALUE.
    Value,
    /// [ISO/IEC 9075-2:2023 §6.35] JSON_QUERY.
    Query,
    /// \[EXTENSION\] JSON_CONTAINS, of a document and a candidate.
    Contains,
}

/// What a call's ON ERROR does with an exception condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnError {
    /// It is raised.
    Raised,
    /// It gives the null value, or, of JSON_EXISTS, False or Unknown. That
    /// is never a value a lookup could miss.
    Null,
    /// It gives a value of its own. That is True, a DEFAULT, or an empty
    /// array or object.
    Value,
}

/// \[EXTENSION\] A call of an SQL/JSON operator as an index reads it,
/// borrowed of the function (`ScalarFunction::json_probe`).
#[derive(Debug, Clone, Copy)]
pub struct JsonProbe<'a> {
    /// The operator.
    pub operator: JsonOperator,
    /// The parsed path. None of JSON_CONTAINS.
    pub path: Option<&'a Path>,
    /// Each PASSING argument's name and whether it is FORMAT JSON, in
    /// the order of the call's arguments after the context item.
    pub passing: &'a [(String, bool)],
    /// The returned type. None of JSON_EXISTS and JSON_CONTAINS.
    pub returning: Option<&'a DataType>,
    /// What ON ERROR does.
    pub on_error: OnError,
    /// Whether an empty result is the null value (NULL ON EMPTY). It always
    /// is of JSON_EXISTS and JSON_CONTAINS.
    pub empty_null: bool,
}

impl JsonProbe<'_> {
    /// Whether a lookup of the call finds every row it is true of, and
    /// raises only where a scan would. It does if its exception conditions
    /// give no value but null, False or Unknown (`OnError::Null`), and every
    /// named variable has an argument. Rows the index cannot read are found by
    /// every probe (RULES.md D34).
    pub fn lookup_safe(&self) -> bool {
        let names: Vec<&str> = self.passing.iter().map(|(name, _)| name.as_str()).collect();
        self.on_error == OnError::Null && self.path.is_none_or(|p| p.check_variables(&names).is_ok())
    }
}

/// [ISO/IEC 9075-2:2023 §6.1] Whether `t` is a datetime type WITH TIME ZONE.
pub(super) fn zoned_type(t: &DataType) -> bool {
    matches!(t, DataType::Time { zoned: true, .. } | DataType::Timestamp { zoned: true, .. })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::parse_path;
    use crate::value::datetime::Clocked;

    fn parse_path_now(text: &str) -> crate::error::Result<Path> {
        parse_path(text, Clocked::default())
    }

    /// Verifies: [EXTENSION] a lookup is safe only if ON ERROR gives no
    /// value a lookup could miss and every variable is passed.
    #[test]
    fn a_lookup_is_safe_only_of_caught_errors_and_named_variables() {
        let path = parse_path_now("lax $.a ? (@ == $v)").unwrap();
        let passing = [("v".to_owned(), false)];
        let p = JsonProbe {
            operator: JsonOperator::Exists,
            path: Some(&path),
            passing: &passing,
            returning: None,
            on_error: OnError::Null,
            empty_null: true,
        };
        assert!(p.lookup_safe());
        assert!(!JsonProbe { on_error: OnError::Value, ..p }.lookup_safe(), "TRUE ON ERROR");
        assert!(!JsonProbe { passing: &[], ..p }.lookup_safe(), "a variable not passed");
    }

    /// A call of `operation` of the path `text`, passing `$v`.
    fn call(text: &str, operation: JsonOperation) -> JsonCall {
        JsonCall::new(text, parse_path_now(text).unwrap(), vec![("v".to_owned(), false)], operation)
    }

    /// Verifies: [EXTENSION] RULES.md D34, the probe of each operator.
    /// JSON_EXISTS ERROR ON ERROR raises, FALSE and UNKNOWN give null, and
    /// TRUE gives a value. JSON_VALUE's slots and JSON_QUERY's behaviours do
    /// as written, and JSON_QUERY's ON EMPTY is null only of NULL ON EMPTY.
    #[test]
    fn each_operator_is_probed_as_its_behaviours_say() {
        use crate::json::{Quotes, Wrapper};
        let exists = |b| call("lax $.a", JsonOperation::Exists(b)).probe().on_error;
        assert_eq!(exists(ExistsBehavior::Error), OnError::Raised);
        assert_eq!((exists(ExistsBehavior::False), exists(ExistsBehavior::Unknown)), (OnError::Null, OnError::Null));
        assert_eq!(exists(ExistsBehavior::True), OnError::Value);
        let int = DataType::Exact { precision: 9, scale: 0, spelled: crate::value::Spelled::Integer };
        let value = |on_error| call("lax $.a", JsonOperation::Value { returning: int.clone(), on_empty: ValueSlot::Null, on_error });
        assert_eq!(value(ValueSlot::Error).probe().on_error, OnError::Raised);
        assert_eq!(value(ValueSlot::Default).probe().on_error, OnError::Value);
        let query = |on_empty, on_error| {
            let returning = DataType::varying(100);
            call("lax $.a", JsonOperation::Query { returning, wrapper: Wrapper::Without, quotes: Quotes::Keep, on_empty, on_error })
        };
        let cases = [
            (QueryBehavior::Error, OnError::Raised),
            (QueryBehavior::Null, OnError::Null),
            (QueryBehavior::EmptyArray, OnError::Value),
            (QueryBehavior::EmptyObject, OnError::Value),
        ];
        for (behavior, on_error) in cases {
            let q = query(QueryBehavior::Null, behavior);
            let p = q.probe();
            assert_eq!((p.operator, p.on_error, p.empty_null), (JsonOperator::Query, on_error, true), "{behavior:?}");
            assert!(p.returning.is_some_and(DataType::is_character));
        }
        assert!(!query(QueryBehavior::EmptyArray, QueryBehavior::Null).probe().empty_null);
    }
}
