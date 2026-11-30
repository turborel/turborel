//! Tests of the scalar functions of SQL/XML as functions. They cover the
//! name each is called by, the type it declares, and what it refuses of
//! arguments no statement the binder accepts gives it.

use std::sync::Arc;

use super::*;
use crate::value::xml::{IMPLICIT, Typing, XmlType};
use crate::xml::AtomicType;
use crate::xml::schema::SimpleType;

/// An XMLPARSE of `syntax`, stripping whitespace.
fn parser(syntax: Syntax) -> XmlParse {
    XmlParse { syntax, whitespace: Whitespace::Strip, binary: false }
}

/// The name `f` is called by and the type it declares of `args`.
fn declared(f: &dyn ScalarFunction, args: &[DataType]) -> (String, DataType) {
    (f.name().to_owned(), f.return_type(args).unwrap())
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §6.6, §6.11, §6.15, §6.16,
/// §6.17, §6.18, §8.2] [DESIGN] RULES.md R-SAFE-3, the contract of
/// `ScalarFunction` each built-in one passes, of `name` and `return_type`.
/// Each scalar function of SQL/XML is called by its key words and declares
/// the type of its result. XMLPARSE declares an untyped document or content, IS DOCUMENT and IS
/// CONTENT a boolean, and XMLDOCUMENT and XMLCAST their target. XMLCOPY
/// declares its argument's, and the publishing functions XML(SEQUENCE).
#[test]
fn xml_functions_name_themselves_and_their_types() {
    assert_eq!(declared(&parser(Syntax::Document), &[]), ("XMLPARSE".to_owned(), DataType::Xml(XmlType::Document(Typing::Untyped))));
    assert_eq!(declared(&parser(Syntax::Content), &[]), ("XMLPARSE".to_owned(), DataType::Xml(XmlType::Content(Typing::Untyped))));
    assert_eq!(declared(&XmlIs(Syntax::Document), &[]), ("IS DOCUMENT".to_owned(), DataType::Boolean));
    assert_eq!(declared(&XmlIs(Syntax::Content), &[]), ("IS CONTENT".to_owned(), DataType::Boolean));
    let content = DataType::Xml(XmlType::Content(Typing::Any));
    assert_eq!(declared(&XmlDocument(content.clone()), &[]), ("XMLDOCUMENT".to_owned(), content.clone()));
    assert_eq!(declared(&XmlCopy, std::slice::from_ref(&content)), ("XMLCOPY".to_owned(), content.clone()));
    assert_eq!(declared(&XmlCopy, &[]), ("XMLCOPY".to_owned(), DataType::Xml(IMPLICIT)));
    let cast_in = XmlCastIn { target: XmlType::Sequence, base: AtomicType::Int, collection: None, encoding: BinaryEncoding::Base64 };
    assert_eq!(declared(&cast_in, &[]), ("XMLCAST".to_owned(), DataType::Xml(XmlType::Sequence)));
    let xmlt = Arc::new(SimpleType::built_in(AtomicType::Int));
    let cast_out = XmlCastOut { xmlt, adjust: None, fraction: None, given: DataType::Boolean };
    assert_eq!(declared(&cast_out, &[]), ("XMLCAST".to_owned(), DataType::Boolean));
    let publishing: [(&dyn ScalarFunction, &str); 4] =
        [(&XmlComment, "XMLCOMMENT"), (&XmlText(BinaryEncoding::Hex), "XMLTEXT"), (&XmlPi("p".into()), "XMLPI"), (&XmlConcat, "XMLCONCAT")];
    for (f, name) in publishing {
        assert_eq!(declared(f, &[]), (name.to_owned(), DataType::Xml(XmlType::Sequence)));
    }
}

/// Verifies: [DESIGN] RULES.md R-ERR-2 XMLPARSE given a boolean, and
/// XMLSERIALIZE given a value not XML, which the binder never gives them,
/// refuse it as a misuse of the interface, SQLCODE -910, never a panic. A
/// null argument is the null value.
#[test]
fn xml_functions_refuse_arguments_of_other_types() {
    let parse = XmlParse { syntax: Syntax::Content, whitespace: Whitespace::Preserve, binary: false };
    let number = Value::Bool(true);
    assert_eq!(parse.call(std::slice::from_ref(&number)).unwrap_err().sqlcode(), -910_i32);
    assert!(matches!(parse.call(&[Value::Null]).unwrap(), Value::Null));
    let serialization = Serialization {
        syntax: Syntax::Content,
        target: DataType::Boolean,
        binary: false,
        utf16: false,
        version: Version::V10,
        declaration: None,
    };
    assert_eq!(XmlSerialize(serialization).call(&[number]).unwrap_err().sqlcode(), -910_i32);
}

/// Verifies: [DESIGN] RULES.md D18, D106 XMLPARSE takes text of at most
/// Turborel's limit of 64 MiB, and longer text is refused with SQLCODE
/// -900 before it is parsed. The text of an octet string is none, as it
/// is parsed by its encoding.
#[test]
fn text_past_the_limit_is_refused() {
    let long = Value::Char("a".repeat(MAX_INPUT.saturating_add(1)).into());
    let e = parser(Syntax::Content).call(&[long]).unwrap_err();
    assert!(e.code == Code::Unsupported && e.to_string().contains("beyond Turborel's limits"), "{e}");
    assert_eq!(xml_text(&Value::Binary(Binary::of(b"<a/>"))).unwrap(), None);
    assert_eq!(xml_text(&Value::Char("<a/>".into())).unwrap().as_deref(), Some("<a/>"));
}

/// Verifies: [DESIGN] RULES.md R-ERR-2 a character large object whose
/// octets are not UTF-8 is refused as a broken large object, SQLCODE
/// -910, as every other reader of one refuses it. Regression (R-TEST-7)
/// for XMLPARSE reporting it as corrupt, SQLCODE -916, unlike the rest.
#[test]
fn a_character_large_object_not_utf8_is_broken() {
    use crate::value::lob::{Lob, LobKind, Part};
    let lob = Lob::of_parts(LobKind::Character, vec![Part::Inline(Arc::from(&[0xFF_u8][..]), 1)]);
    let e = parser(Syntax::Content).call(&[Value::Lob(lob.clone())]).unwrap_err();
    assert_eq!(e.sqlcode(), -910_i32, "{e}");
    assert!(e.to_string().contains("a large object is broken"), "{e}");
    assert_eq!(xml_text(&Value::Lob(lob)).unwrap_err().sqlcode(), -910_i32);
}

/// Verifies: [DESIGN] RULES.md R-ERR-2 XMLVALIDATE and IS VALID given a
/// value not XML, which the binder never gives them, refuse it as a misuse
/// of the interface, SQLCODE -910, as XMLSERIALIZE does. A null argument is
/// the null value. Regression (R-TEST-7) for both giving the null value of
/// any argument not XML.
#[test]
fn validations_refuse_arguments_not_xml() {
    use crate::ast::Dcs;
    let validate = XmlValidate { dcs: Dcs::Content, by: ValidBy::Namespaces(Vec::new()), declared: DataType::Xml(XmlType::Sequence) };
    let valid = XmlValid { dcs: Dcs::Content, by: ValidBy::Namespaces(Vec::new()) };
    let number = Value::Bool(true);
    assert_eq!(validate.call(std::slice::from_ref(&number)).unwrap_err().sqlcode(), -910_i32);
    assert_eq!(valid.call(std::slice::from_ref(&number)).unwrap_err().sqlcode(), -910_i32);
    assert!(matches!(validate.call(&[Value::Null]).unwrap(), Value::Null));
    assert!(matches!(valid.call(&[Value::Null]).unwrap(), Value::Null));
}
