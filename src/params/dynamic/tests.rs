//! Unit tests of the type a `?` takes beside another operand, and of its
//! the types of length 0 it never takes, and of a value longer than any
//! string (RULES.md D3360, D3362, D3365, R-TEST-1).

use super::{ParameterType, compared_type, conformed};
use crate::error::SqlState;
use crate::value::lob::LobKind;
use crate::value::{Binary, CharUnits, DataType, MAX_BINARY_LENGTH, MAX_CHARACTER_LENGTH, Value};

/// Verifies: [DESIGN] RULES.md D3360 [ISO/IEC 9075-2:2023 §20.7 GR5a xxi,
/// xxv 2 A]. Beside a character string a `?` is CHARACTER VARYING of the
/// longest length, in the string's units; beside a binary string, X''
/// among them, BINARY VARYING of the longest length; beside a number, a
/// large object or a date it is that type.
#[test]
fn a_string_beside_a_parameter_gives_the_longest_of_its_kind() {
    let longest = |units| DataType::Varying { length: MAX_CHARACTER_LENGTH, units };
    let octets = DataType::VarBinary { length: MAX_BINARY_LENGTH };
    for units in [CharUnits::Characters, CharUnits::Octets] {
        for length in [0, 1, 20, MAX_CHARACTER_LENGTH] {
            assert_eq!(compared_type(DataType::Character { length, units }), longest(units), "CHARACTER({length})");
            assert_eq!(compared_type(DataType::Varying { length, units }), longest(units), "VARCHAR({length})");
        }
    }
    assert_eq!(compared_type(DataType::VarBinary { length: 4 }), octets);
    assert_eq!(compared_type(DataType::Binary { length: 0 }), octets, "X''");
    assert_eq!(compared_type(DataType::Binary { length: 2 }), octets);
    let kept = [
        DataType::Exact { precision: 1, scale: 0, spelled: crate::value::Spelled::Numeric },
        DataType::Lob { kind: LobKind::Character, length: 10, units: CharUnits::Characters },
        DataType::Date,
    ];
    for t in kept {
        assert_eq!(compared_type(t.clone()), t);
    }
    assert_eq!(ParameterType::compared(DataType::character(0)), ParameterType::Of(longest(CharUnits::Characters)));
}

/// Verifies: [DESIGN] RULES.md D3362 [ISO/IEC 9075-2:2023 §5.3 SR17, NOTE
/// 129]. A `?` given a string type of length 0, a literal's, takes the
/// longest of its kind instead; any other type it is given it keeps.
#[test]
fn no_parameter_takes_a_string_type_of_length_0() {
    let longest = DataType::varying(MAX_CHARACTER_LENGTH);
    let octets = DataType::VarBinary { length: MAX_BINARY_LENGTH };
    for (empty, wide) in [
        (DataType::character(0), longest.clone()),
        (DataType::varying(0), longest),
        (DataType::Binary { length: 0 }, octets.clone()),
        (DataType::VarBinary { length: 0 }, octets),
    ] {
        assert_eq!(ParameterType::Of(empty.clone()).sized(), ParameterType::Of(wide), "{empty}");
    }
    for kept in [ParameterType::Of(DataType::character(1)), ParameterType::Of(DataType::Binary { length: 1 }), ParameterType::Varying] {
        assert_eq!(kept.clone().sized(), kept);
    }
}

/// Verifies: [DESIGN] RULES.md D3365 [ISO/IEC 9075-2:2023 §20.11 GR6c ii 2
/// A]. A character string one character longer than the longest, cast to a
/// character string type, is 07006, in characters and in octets, and so is
/// a binary string one octet longer cast to a binary string type. One of
/// the longest length is cast as it is, and a long string of few
/// characters but many octets is counted in characters.
#[test]
fn a_value_longer_than_any_string_is_07006() {
    let longest = usize::try_from(MAX_CHARACTER_LENGTH).unwrap_or(usize::MAX);
    let text = |s: String| Value::Char(s.as_str().into());
    let state = |v: Value, t: &DataType| conformed(v, t).map(|(v, w)| (v.to_string().len(), w)).map_err(|e| e.sqlstate());
    let varying = DataType::varying(MAX_CHARACTER_LENGTH);
    let past = Err(SqlState::RESTRICTED_DATA_TYPE);
    assert_eq!(state(text("a".repeat(longest + 1)), &varying), past);
    assert_eq!(state(text("a".repeat(longest + 1)), &DataType::character(5)), past, "not cut to 5 either");
    let octets = DataType::Varying { length: MAX_CHARACTER_LENGTH, units: CharUnits::Octets };
    // 16,384 characters of two octets each, 32,768 octets.
    let wide = || text("é".repeat(16_384));
    assert_eq!(state(wide(), &octets), past, "in octets");
    assert_eq!(state(wide(), &varying), Ok((32_768, None)), "few characters");
    assert_eq!(state(text("a".repeat(longest)), &varying), Ok((longest, None)));
    let bytes = |n: u32| Value::Binary(Binary::new(vec![1; usize::try_from(n).unwrap_or(0)]));
    let binary = |v: Value, t: &DataType| conformed(v, t).map(|_| ()).map_err(|e| e.sqlstate());
    let varbinary = DataType::VarBinary { length: MAX_BINARY_LENGTH };
    assert_eq!(binary(bytes(MAX_BINARY_LENGTH + 1), &varbinary), Err(SqlState::RESTRICTED_DATA_TYPE));
    assert_eq!(binary(bytes(MAX_BINARY_LENGTH), &varbinary), Ok(()));
}
