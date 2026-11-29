//! The bound of the GML representation [ISO/IEC 13249-3:2016 (DIS, SC32
//! N2593) §5.1.60 DR 1, §5.1.61 DR 1].

use crate::error::SqlState;
use crate::functions::ScalarFunction;
use crate::geometry::MAX_GEOMETRY_AS_GML;
use crate::geometry::model::Kind;
use crate::geometry::representations::{Format, FromRepresentation, gml_limited};
use crate::value::Value;
use crate::value::lob::Lob;

/// Verifies: [ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §5.1.61 DR 1;
/// ISO/IEC 9075-2:2023 §9.2 GR 3b vii] GML of ST_MaxGeometryAsGML
/// characters is kept, and of one more raises string data, right
/// truncation, whichever routine writes or reads it.
#[test]
fn gml_is_bounded() {
    let most = usize::try_from(MAX_GEOMETRY_AS_GML).unwrap();
    assert_eq!(gml_limited("é".repeat(most)).unwrap().chars().count(), most);
    assert_eq!(gml_limited("x".repeat(most.saturating_add(1))).unwrap_err().sqlstate(), SqlState::STRING_DATA_RIGHT_TRUNCATION);
}

/// Verifies: [ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §5.1.60 DR 1,
/// §5.1.64] a GML large object of ST_MaxGeometryAsGML characters is read
/// though its octets are more. Regression test. Its octets were first
/// read against the octet bound of the other representations, so it was
/// refused as an unsupported size.
#[test]
fn gml_of_wide_characters_is_bounded_in_characters() {
    let point = "<gml:Point><gml:pos>1 2</gml:pos></gml:Point>";
    let most = usize::try_from(MAX_GEOMETRY_AS_GML).unwrap();
    let pad = most.saturating_sub(point.len()).saturating_sub("<!---->".len());
    let gml = format!("<!--{}-->{point}", "\u{e9}".repeat(pad));
    assert_eq!(gml.chars().count(), most);
    let read = FromRepresentation { name: "ST_GEOMFROMGML", format: Format::Gml, target: Kind::Geometry, with_srid: false };
    let g = read.call(&[Value::Lob(Lob::of_text(&gml)), Value::Null]).unwrap();
    assert!(crate::geometry::kind::payload(&g).is_some());
}
