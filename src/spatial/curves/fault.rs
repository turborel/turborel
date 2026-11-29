//! The SQL/MM Spatial exception conditions the curve, surface and format
//! engines raise, ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §22 Table 16,
//! each with its class 2F subclass. Every error is SQLCODE -301.

use crate::error::{Code, SqlError, SqlState};

/// A condition of §22 Table 16.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// F02 invalid argument.
    InvalidArgument,
    /// F03 null argument.
    NullArgument,
    /// F07 null exterior ring.
    NullExteriorRing,
    /// F06 element is an empty set.
    ElementEmpty,
    /// F11 non-contiguous curves.
    NonContiguousCurves,
    /// F14 unsupported unit specified.
    UnsupportedUnit,
    /// F22 invalid well-known text representation.
    InvalidText,
    /// F23 invalid well-known binary representation.
    InvalidBinary,
    /// F24 invalid GML representation.
    InvalidGml,
    /// F25 mixed coordinate dimensions.
    MixedDimensions,
    /// F59 unknown spatial reference system.
    UnknownSrs,
    /// F67 polygon value is not a triangle value.
    NotATriangle,
    /// F66 triangles cannot have holes.
    TrianglesHaveNoHoles,
    /// F71 at least 3 points are required.
    ThreePointsRequired,
    /// F72 both geometries must be 3D.
    BothNot3D,
    /// F74 invalid geometry.
    InvalidGeometry,
    /// F75 exterior ring must have exactly 4 points.
    FourPointRing,
    /// F76 curve has multiple segments.
    MultipleSegments,
    /// F77 exactly three points are required.
    ExactlyThreePoints,
    /// F78 points are collinear.
    Collinear,
    /// F79 the given distance is longer than curve.
    DistanceTooLong,
    /// F80 the point is not on the curve.
    PointNotOnCurve,
    /// F84 missing measure value(s).
    MissingMeasures,
    /// F85 non-contiguous surfaces.
    NonContiguousSurfaces,
    /// F86 incorrect number of vectors.
    VectorCount,
}

impl Fault {
    /// The SQLSTATE: class 2F, subclass F01 to F98.
    pub fn sqlstate(self) -> SqlState {
        match self {
            Fault::InvalidArgument => SqlState::SPATIAL_INVALID_ARGUMENT,
            Fault::NullArgument => SqlState::SPATIAL_NULL_ARGUMENT,
            Fault::NullExteriorRing => SqlState::SPATIAL_NULL_EXTERIOR_RING,
            Fault::ElementEmpty => SqlState::SPATIAL_ELEMENT_IS_AN_EMPTY_SET,
            Fault::NonContiguousCurves => SqlState::SPATIAL_NON_CONTIGUOUS_CURVES,
            Fault::UnsupportedUnit => SqlState::SPATIAL_UNSUPPORTED_UNIT_SPECIFIED,
            Fault::InvalidText => SqlState::SPATIAL_INVALID_WKT,
            Fault::InvalidBinary => SqlState::SPATIAL_INVALID_WKB,
            Fault::InvalidGml => SqlState::SPATIAL_INVALID_GML,
            Fault::MixedDimensions => SqlState::SPATIAL_MIXED_COORDINATE_DIMENSIONS,
            Fault::UnknownSrs => SqlState::SPATIAL_UNKNOWN_SPATIAL_REFERENCE_SYSTEM,
            Fault::NotATriangle => SqlState::SPATIAL_POLYGON_NOT_A_TRIANGLE,
            Fault::TrianglesHaveNoHoles => SqlState::SPATIAL_TRIANGLES_CANNOT_HAVE_HOLES,
            Fault::ThreePointsRequired => SqlState::SPATIAL_AT_LEAST_THREE_POINTS,
            Fault::BothNot3D => SqlState::SPATIAL_BOTH_GEOMETRIES_MUST_BE_3D,
            Fault::InvalidGeometry => SqlState::SPATIAL_INVALID_GEOMETRY,
            Fault::FourPointRing => SqlState::SPATIAL_EXTERIOR_RING_NOT_FOUR_POINTS,
            Fault::MultipleSegments => SqlState::SPATIAL_CURVE_HAS_MULTIPLE_SEGMENTS,
            Fault::ExactlyThreePoints => SqlState::SPATIAL_EXACTLY_THREE_POINTS,
            Fault::Collinear => SqlState::SPATIAL_POINTS_ARE_COLLINEAR,
            Fault::DistanceTooLong => SqlState::SPATIAL_DISTANCE_LONGER_THAN_CURVE,
            Fault::PointNotOnCurve => SqlState::SPATIAL_POINT_NOT_ON_CURVE,
            Fault::MissingMeasures => SqlState::SPATIAL_MISSING_MEASURE_VALUES,
            Fault::NonContiguousSurfaces => SqlState::SPATIAL_NON_CONTIGUOUS_SURFACES,
            Fault::VectorCount => SqlState::SPATIAL_INCORRECT_NUMBER_OF_VECTORS,
        }
    }

    /// The condition's words in Table 16.
    pub fn words(self) -> &'static str {
        match self {
            Fault::InvalidArgument => "invalid argument",
            Fault::NullArgument => "null argument",
            Fault::NullExteriorRing => "null exterior ring",
            Fault::ElementEmpty => "element is an empty set",
            Fault::NonContiguousCurves => "non-contiguous curves",
            Fault::UnsupportedUnit => "unsupported unit specified",
            Fault::InvalidText => "invalid well-known text representation",
            Fault::InvalidBinary => "invalid well-known binary representation",
            Fault::InvalidGml => "invalid GML representation",
            Fault::MixedDimensions => "mixed coordinate dimensions",
            Fault::UnknownSrs => "unknown spatial reference system",
            Fault::NotATriangle => "polygon value is not a triangle value",
            Fault::TrianglesHaveNoHoles => "triangles cannot have holes",
            Fault::ThreePointsRequired => "at least 3 points are required",
            Fault::BothNot3D => "both geometries must be 3D",
            Fault::InvalidGeometry => "invalid geometry",
            Fault::FourPointRing => "exterior ring must have exactly 4 points",
            Fault::MultipleSegments => "curve has multiple segments",
            Fault::ExactlyThreePoints => "exactly three points are required",
            Fault::Collinear => "points are collinear",
            Fault::DistanceTooLong => "the given distance is longer than curve",
            Fault::PointNotOnCurve => "the point is not on the curve",
            Fault::MissingMeasures => "missing measure value(s)",
            Fault::NonContiguousSurfaces => "non-contiguous surfaces",
            Fault::VectorCount => "incorrect number of vectors",
        }
    }

    /// The error, its message the rule `rule` cites and then `detail`.
    pub fn at(self, rule: &str, detail: &str) -> SqlError {
        SqlError::new(Code::Data, format!("[{rule}] SQL/MM Spatial exception - {}: {detail}", self.words())).with_state(self.sqlstate())
    }
}

/// The standard every citation in these engines names, as printed.
pub const STANDARD: &str = "ISO/IEC 13249-3:2016 (DIS, SC32 N2593)";

/// A citation of `clause` of [`STANDARD`].
pub fn rule(clause: &str) -> String {
    format!("{STANDARD} {clause}")
}

/// [`Fault::at`] for `clause` of [`STANDARD`].
pub fn fault(kind: Fault, clause: &str, detail: &str) -> SqlError {
    kind.at(&rule(clause), detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §22 Table 16] Each
    /// condition carries its class 2F subclass and words, and the error
    /// cites the clause it breaks.
    #[test]
    fn faults_carry_their_table_16_states() {
        let error = fault(Fault::MixedDimensions, "§5.1.67", "a point lacks z");
        assert_eq!(error.code, Code::Data);
        assert_eq!(error.sqlstate().as_str(), "2FF25");
        assert!(error.msg.contains("mixed coordinate dimensions"));
        assert!(error.rule.as_deref().is_some_and(|r| r.ends_with("§5.1.67")), "{:?}", error.rule);
        for kind in [Fault::InvalidArgument, Fault::VectorCount, Fault::DistanceTooLong, Fault::Collinear] {
            assert!(kind.sqlstate().as_str().starts_with("2FF"));
            assert_ne!(kind.words(), "");
        }
    }

    /// Verifies: [ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §22 Table 16] Every
    /// condition of the table has its own subclass of class 2F and the
    /// table's words, and its error carries that SQLSTATE.
    #[test]
    fn every_condition_has_its_table_16_subclass_and_words() {
        let table = [
            (Fault::InvalidArgument, "2FF02", "invalid argument"),
            (Fault::NullArgument, "2FF03", "null argument"),
            (Fault::NullExteriorRing, "2FF07", "null exterior ring"),
            (Fault::ElementEmpty, "2FF06", "element is an empty set"),
            (Fault::NonContiguousCurves, "2FF11", "non-contiguous curves"),
            (Fault::UnsupportedUnit, "2FF14", "unsupported unit specified"),
            (Fault::InvalidText, "2FF22", "invalid well-known text representation"),
            (Fault::InvalidBinary, "2FF23", "invalid well-known binary representation"),
            (Fault::InvalidGml, "2FF24", "invalid GML representation"),
            (Fault::MixedDimensions, "2FF25", "mixed coordinate dimensions"),
            (Fault::UnknownSrs, "2FF59", "unknown spatial reference system"),
            (Fault::NotATriangle, "2FF67", "polygon value is not a triangle value"),
            (Fault::TrianglesHaveNoHoles, "2FF66", "triangles cannot have holes"),
            (Fault::ThreePointsRequired, "2FF71", "at least 3 points are required"),
            (Fault::BothNot3D, "2FF72", "both geometries must be 3D"),
            (Fault::InvalidGeometry, "2FF74", "invalid geometry"),
            (Fault::FourPointRing, "2FF75", "exterior ring must have exactly 4 points"),
            (Fault::MultipleSegments, "2FF76", "curve has multiple segments"),
            (Fault::ExactlyThreePoints, "2FF77", "exactly three points are required"),
            (Fault::Collinear, "2FF78", "points are collinear"),
            (Fault::DistanceTooLong, "2FF79", "the given distance is longer than curve"),
            (Fault::PointNotOnCurve, "2FF80", "the point is not on the curve"),
            (Fault::MissingMeasures, "2FF84", "missing measure value(s)"),
            (Fault::NonContiguousSurfaces, "2FF85", "non-contiguous surfaces"),
            (Fault::VectorCount, "2FF86", "incorrect number of vectors"),
        ];
        let mut seen = std::collections::BTreeSet::new();
        for (kind, state, words) in table {
            assert_eq!(kind.sqlstate().as_str(), state);
            assert_eq!(kind.words(), words);
            assert_eq!(fault(kind, "§22", "detail").sqlstate().as_str(), state);
            assert!(seen.insert(state), "{state} is given twice");
        }
    }
}
