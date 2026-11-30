//! Tests of the functions of the mappings of names.

use super::*;

/// CHARACTER VARYING(`length`).
fn varying(length: u32) -> DataType {
    DataType::Varying { length, units: CharUnits::Characters }
}

/// Verifies: [EXTENSION] [ISO/IEC 9075-14:2006 draft §9.1, §9.3 GR5]
/// RULES.md D106 the result's length is what the mapping of the longest
/// argument can reach. Of an XML Name it is twice its characters, each a
/// double quote doubled, and the quotes. Of an identifier it is nine for
/// each character, an escape beyond the Basic Multilingual Plane. It is at
/// most `MAX_CHARACTER_LENGTH`. An argument of no character string is
/// refused.
#[test]
fn result_types_bound_the_mapping() {
    let (to_identifier, partial, full) = (NameToIdentifier, IdentifierToName(Escape::Partial), IdentifierToName(Escape::Full));
    assert_eq!(to_identifier.return_type(&[varying(10)]).unwrap(), varying(22));
    assert_eq!(partial.return_type(&[DataType::Character { length: 3, units: CharUnits::Octets }]).unwrap(), varying(27));
    assert_eq!(full.return_type(&[varying(MAX_CHARACTER_LENGTH)]).unwrap(), varying(MAX_CHARACTER_LENGTH));
    assert_eq!(partial.return_type(&[DataType::Boolean]).unwrap_err().sqlcode(), -103_i32);
    assert!(to_identifier.return_type(&[]).is_err());
    assert_eq!((partial.name(), full.name()), (IDENTIFIER_TO_XMLNAME, IDENTIFIER_TO_XMLNAME_FULLY));
    assert!(partial.parameter_type(0, &[None]).is_some());
}

/// Verifies: [EXTENSION] [ISO/IEC 9075-14:2006 draft §9.1, §9.3]
/// RULES.md D106 each maps its string, and the null value to the null
/// value. A mapping longer than a character varying string holds is
/// SQLSTATE 22001.
#[test]
fn calls_map_names() {
    let call = |f: &dyn ScalarFunction, v: Value| format!("{:?}", f.call(&[v]).unwrap());
    let of = |s: &str| Value::Char(s.into());
    let shown = |s: &str| format!("{:?}", of(s));
    assert_eq!(call(&NameToIdentifier, of("_x0020_a")), shown("\" a\""));
    assert_eq!(call(&IdentifierToName(Escape::Partial), of("a:b c")), shown("a:b_x0020_c"));
    assert_eq!(call(&IdentifierToName(Escape::Full), of("a:b")), shown("a_x003A_b"));
    assert_eq!(call(&NameToIdentifier, Value::Null), format!("{:?}", Value::Null));
    let long = " ".repeat(usize::try_from(MAX_CHARACTER_LENGTH).unwrap());
    let error = IdentifierToName(Escape::Partial).call(&[Value::Char(long.into())]).unwrap_err();
    assert_eq!(error.sqlstate().as_str(), "22001");
    assert!(NameToIdentifier.call(&[]).is_err());
}

/// Verifies: [DESIGN] RULES.md R-ERR-2 an error of IDENTIFIER_TO_XMLNAME
/// names the variant called. The fully escaping one names itself when given
/// no argument, an argument of no character string, or text whose mapping
/// is too long. Regression (R-TEST-7) for every error naming the partial
/// variant.
#[test]
fn errors_name_the_variant_called() {
    let full = IdentifierToName(Escape::Full);
    let long = Value::Char(" ".repeat(usize::try_from(MAX_CHARACTER_LENGTH).unwrap()).into());
    let errors = [
        full.return_type(&[]).unwrap_err(),
        full.return_type(&[DataType::Boolean]).unwrap_err(),
        full.call(&[]).unwrap_err(),
        full.call(&[long]).unwrap_err(),
    ];
    for e in errors {
        assert!(e.to_string().contains(IDENTIFIER_TO_XMLNAME_FULLY), "{e}");
    }
}
