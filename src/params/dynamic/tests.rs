//! Unit tests of the type a `?` takes beside another operand, and of its
//! the types of length 0 it never takes (RULES.md D3360, D3362, R-TEST-1).

use super::{ParameterType, compared_type};
use crate::value::lob::LobKind;
use crate::value::{CharUnits, DataType, MAX_BINARY_LENGTH, MAX_CHARACTER_LENGTH};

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
