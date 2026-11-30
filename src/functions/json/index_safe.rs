//! \[EXTENSION\] Which calls of an SQL/JSON query operator may be part of
//! an index's key (RULES.md D92). A call may if every row gives a value
//! and none an exception condition, and the value is the same whatever
//! the session.
//!
//! An exception condition the operator raises of a row [ISO/IEC
//! 9075-2:2023 §6.28 GR6, §6.35 GR6, §8.23 GR] is replaced as its ON ERROR
//! clause says. So a call is admitted only if that is not ERROR. Its
//! DEFAULT, an argument, is cast to the returned type only on a row that
//! takes it [§9.48 GR5d i]. So it must be a constant the cast takes, or of
//! that type already. One that may raise is no argument but is evaluated
//! in a CASE (`functions/json/lazy.rs`), whose functions admit nothing.
//! JSON_QUERY raises 22001 of a text longer than its type whatever ON
//! ERROR says [§9.43 GR2a iii]. So it must return JSON or the longest
//! character string. A datetime of a path's `datetime()`, `time_tz()` or
//! `timestamp_tz()`, or of a type with a time zone, is of the session's
//! time zone, so neither is admitted. Nor is a large object, which a call
//! reads whole only up to a chunk.

use super::probe::zoned_type as zoned;
use super::{JsonCall, JsonOperation, ValueSlot};
use crate::index::expression::KeyArgument;
use crate::json::{ExistsBehavior, IMPLICIT_RETURNING, QueryBehavior};
use crate::value::{DataType, cast_warned};

impl JsonCall {
    /// \[EXTENSION\] Whether a call of `args`, its context item's, its
    /// PASSING arguments' and its DEFAULTs', may be part of an index's key
    /// (`ScalarFunction::index_safe`, RULES.md D92).
    pub fn key_safe(&self, args: &[KeyArgument<'_>]) -> bool {
        let Some((context, rest)) = args.split_first() else { return false };
        let Some((passing, defaults)) = rest.split_at_checked(self.passing.len()) else { return false };
        let item = context.data_type.is_some_and(|t| *t == DataType::Json || plain(t));
        item && passing.iter().all(|p| p.data_type.is_some_and(scalar)) && !self.path.zoned() && self.operation_safe(defaults)
    }

    /// Whether its operation raises no exception condition, its DEFAULTs
    /// `defaults`.
    fn operation_safe(&self, defaults: &[KeyArgument<'_>]) -> bool {
        match &self.operation {
            JsonOperation::Exists(on_error) => *on_error != ExistsBehavior::Error,
            JsonOperation::Value { returning, on_empty, on_error } => {
                let slots = [*on_empty, *on_error];
                let taken = slots.iter().filter(|s| **s == ValueSlot::Default).count() == defaults.len();
                *on_error != ValueSlot::Error && taken && !zoned(returning) && defaults.iter().all(|d| cast_to(d, returning))
            }
            JsonOperation::Query { returning, on_error, .. } => {
                *on_error != QueryBehavior::Error && (*returning == DataType::Json || *returning == IMPLICIT_RETURNING)
            }
        }
    }
}

/// A character string type of no large object.
fn plain(t: &DataType) -> bool {
    t.is_character() && !t.is_lob()
}

/// Whether a PASSING argument of type `t` is one an SQL/JSON scalar takes
/// whole and of no time zone. That is a character string, a number, a
/// truth value, a datetime without time zone, or JSON.
fn scalar(t: &DataType) -> bool {
    let other = matches!(t, DataType::Boolean | DataType::Date | DataType::Json) || t.is_numeric();
    plain(t) || other || (t.is_datetime() && !zoned(t))
}

/// Whether the DEFAULT `d` is cast to `returning` without an error of any
/// row. It is so of a constant whose cast succeeds, or of a value of that
/// type.
fn cast_to(d: &KeyArgument<'_>, returning: &DataType) -> bool {
    match d.constant {
        Some(v) => cast_warned(v.clone(), returning).is_ok(),
        None => d.data_type == Some(returning),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::parse_path;
    use crate::value::datetime::Clocked;

    /// A call of `operation` of the path `text`, passing `$x`.
    fn call(text: &str, operation: JsonOperation) -> JsonCall {
        JsonCall::new(text, parse_path(text, Clocked::default()).unwrap(), vec![("x".to_owned(), false)], operation)
    }

    /// Whether `c` may key an index, of a JSON context item and an integer
    /// for `$x`.
    fn keyed(c: &JsonCall) -> bool {
        let int = DataType::Exact { precision: 9, scale: 0, spelled: crate::value::Spelled::Integer };
        c.key_safe(&[
            KeyArgument { data_type: Some(&DataType::Json), constant: None },
            KeyArgument { data_type: Some(&int), constant: None },
        ])
    }

    /// A JSON_VALUE of the path `text`, returning `returning`, with
    /// `on_error`.
    fn value(text: &str, returning: DataType, on_error: ValueSlot) -> JsonCall {
        call(text, JsonOperation::Value { returning, on_empty: ValueSlot::Null, on_error })
    }

    /// Verifies: [EXTENSION] RULES.md D92 a JSON_VALUE call keys an index
    /// only if ON ERROR is not ERROR, its path reads no zoned datetime and
    /// its returned type has no time zone. MC/DC is shown by each condition
    /// alone making it unsafe.
    #[test]
    fn a_call_keys_an_index_only_without_errors_or_zones() {
        let plain = DataType::varying(100);
        assert!(keyed(&value("lax $.a", plain.clone(), ValueSlot::Null)));
        assert!(!keyed(&value("lax $.a", plain.clone(), ValueSlot::Error)), "ERROR ON ERROR");
        assert!(!keyed(&value("lax $.a.timestamp_tz()", plain.clone(), ValueSlot::Null)), "timestamp_tz()");
        assert!(!keyed(&value("lax $.a ? (@.datetime() == $x)", plain, ValueSlot::Null)), "datetime() in a filter");
        let tz = DataType::Timestamp { precision: 6, zoned: true };
        assert!(!keyed(&value("lax $.a", tz, ValueSlot::Null)), "WITH TIME ZONE");
        let unzoned = DataType::Timestamp { precision: 6, zoned: false };
        assert!(keyed(&value("lax $.a", unzoned, ValueSlot::Null)));
    }

    /// Verifies: [EXTENSION] RULES.md D15, D92 a zoned datetime read
    /// anywhere in a path makes a call unsafe to key an index. It may be in
    /// a sign's or an arithmetic's operand, a subscript and its range end,
    /// and a filter's EXISTS, LIKE_REGEX, comparison, STARTS WITH, IS
    /// UNKNOWN, NOT, AND and OR. A path reading only plain items in each is
    /// safe.
    #[test]
    fn a_zoned_datetime_anywhere_in_a_path_is_unsafe() {
        let exists = |text| keyed(&call(text, JsonOperation::Exists(ExistsBehavior::False)));
        let zoned = [
            "lax -$.a.datetime()",
            "lax $.a + $.b.datetime()",
            "lax $.a[$.b.datetime() to 3]",
            "lax $.a[1 to $.b.time_tz()]",
            "lax $.a ? (exists(@.datetime()))",
            "lax $.a ? (@.datetime() like_regex \"x\")",
            "lax $.a ? (@.datetime() starts with \"x\")",
            "lax $.a ? ((@.datetime() == 1) is unknown)",
            "lax $.a ? (!(@.datetime() == 1))",
            "lax $.a ? (@ == 1 && @.datetime() == 1)",
            "lax $.a ? (@ == 1 || @.datetime() == 1)",
        ];
        for text in zoned {
            assert!(!exists(text), "{text}");
        }
        let plain = [
            "lax -$.a.size()",
            "lax $.a * $.b",
            "lax $.a[1 to last]",
            "lax $.a ? (exists(@.b) && @ like_regex \"x\" || !(@ starts with \"y\") || (@ > 1) is unknown)",
            "lax $.*.type()",
        ];
        for text in plain {
            assert!(exists(text), "{text}");
        }
    }

    /// Verifies: [EXTENSION] [ISO/IEC 9075-2:2023 §9.43 GR2a iii] RULES.md
    /// D92 a JSON_QUERY call keys an index only if ON ERROR is not ERROR
    /// and it returns JSON or the longest character string, as a shorter
    /// one raises 22001 whatever ON ERROR says.
    #[test]
    fn a_query_keys_an_index_only_of_caught_errors_and_whole_text() {
        use crate::json::{Quotes, Wrapper};
        let query = |returning, on_error| {
            keyed(&call(
                "lax $.a",
                JsonOperation::Query {
                    returning,
                    wrapper: Wrapper::Without,
                    quotes: Quotes::Keep,
                    on_empty: QueryBehavior::Null,
                    on_error,
                },
            ))
        };
        assert!(query(DataType::Json, QueryBehavior::Null));
        assert!(query(IMPLICIT_RETURNING, QueryBehavior::EmptyArray));
        assert!(!query(DataType::Json, QueryBehavior::Error), "ERROR ON ERROR");
        assert!(!query(DataType::varying(100), QueryBehavior::Null), "a shorter string");
    }
}
