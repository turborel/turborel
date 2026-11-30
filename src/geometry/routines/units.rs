//! The unit forms of ST_Buffer, ST_Distance, ST_Length, ST_Area and
//! ST_Perimeter [ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §5.1.30, §5.1.41,
//! §7.1.2, §8.1.2, §8.1.4]. A value's numbers are in its system's
//! `<linear unit>`, and a unit form converts them by the CONVERSION_FACTOR
//! rows of ST_UNITS_OF_MEASURE (`spatial::srs::units`).
//!
//! The unspecified plane, SRID 0, measures in metres, the
//! implementation-defined unit of §5.1.41 Description 2b ii. A geographic
//! system's unit forms are geodetic (`geodetic.rs`). Another system
//! without a `<linear unit>` supports no linear unit for a planar measure,
//! so its unit forms raise unsupported unit specified [§5.1.41
//! Description 4c]. So do the planar factors of a geographic system that
//! an index bound asks for. A system is one supplied or one
//! the statement's catalog defines (`SpatialRefSys::from_srid_in`). A
//! call without a catalog, a constant folded as a statement is planned,
//! knows only those supplied, and leaves any other to its statement.

use crate::error::{Code, Result, SqlError, SqlState};
use crate::geometry::Systems;
use crate::spatial::srs::system::SpatialRefSys;
use crate::spatial::srs::units::{self, Kind};
use crate::spatial::srs::{Condition, Fault, system};

/// The SQL exception condition of an engine fault, its §22 subclass.
pub(in crate::geometry) fn fault(f: &Fault) -> SqlError {
    SqlError::new(Code::Data, f.message.clone()).with_state(state(f.condition))
}

/// The SQLSTATE of `condition`, class 2F and its §22 Table 16 subclass:
/// the engine names its conditions, and the SQL layer gives each its state.
fn state(condition: Condition) -> SqlState {
    match condition {
        Condition::InvalidArgument => SqlState::SPATIAL_INVALID_ARGUMENT,
        Condition::DivisionByZero => SqlState::SPATIAL_ATTEMPTED_DIVISION_BY_ZERO,
        Condition::UnsupportedUnit => SqlState::SPATIAL_UNSUPPORTED_UNIT_SPECIFIED,
        Condition::FailedToTransform => SqlState::SPATIAL_FAILED_TO_TRANSFORM_GEOMETRY,
        Condition::EmptyPoint => SqlState::SPATIAL_EMPTY_POINT_VALUE,
        Condition::PointNotWellFormed => SqlState::SPATIAL_POINT_VALUE_NOT_WELL_FORMED,
        Condition::PointsEqual => SqlState::SPATIAL_POINTS_ARE_EQUAL,
        Condition::NotALine => SqlState::SPATIAL_LINESTRING_IS_NOT_A_LINE,
        Condition::DegenerateLine => SqlState::SPATIAL_DEGENERATE_LINE_HAS_NO_DIRECTION,
        Condition::InvalidText => SqlState::SPATIAL_INVALID_WKT,
        Condition::InvalidGml => SqlState::SPATIAL_INVALID_GML,
        Condition::UnknownSystem => SqlState::SPATIAL_UNKNOWN_SPATIAL_REFERENCE_SYSTEM,
    }
}

/// Metres per unit of the numbers of a value of SRID `srid`.
fn metres_per_unit(srid: i32, systems: Systems<'_>) -> Result<f64> {
    if srid == system::UNSPECIFIED {
        return Ok(1.0_f64);
    }
    let system = SpatialRefSys::from_srid_in(srid, systems).map_err(|f| fault(&f))?;
    system.definition().and_then(|cs| cs.linear_unit()).map(|unit| unit.factor).ok_or_else(|| {
        SqlError::new(
            Code::Data,
            format!("[ISO/IEC 13249-3:2016 §5.1.41 Description 4c] the system of SRID {srid} has no linear unit for a planar measure"),
        )
        .with_state(SqlState::SPATIAL_UNSUPPORTED_UNIT_SPECIFIED)
    })
}

/// Metres per unit of the linear unit named `name`.
fn metres_per(name: &str) -> Result<f64> {
    units::require(name, Kind::Linear).map(|unit| unit.factor).map_err(|f| fault(&f))
}

/// A length of `metres` in the linear unit named `name`.
pub(in super::super) fn metres_in(metres: f64, name: &str) -> Result<f64> {
    Ok(units::convert(metres, 1.0_f64, metres_per(name)?))
}

/// An area of `square` square metres in the square of the unit `name`.
pub(super) fn square_metres_in(square: f64, name: &str) -> Result<f64> {
    Ok(units::convert_area(square, 1.0_f64, metres_per(name)?))
}

/// A length `value` in the unit `name`, in metres.
pub(in super::super) fn metres_of(value: f64, name: &str) -> Result<f64> {
    Ok(units::convert(value, metres_per(name)?, 1.0_f64))
}

/// Of a length of a value of SRID `srid` in the unit `name`, the metres
/// per the system's unit and per that one, which `length_in` converts
/// between, so a nearest read bounds its measure as it is computed (D135).
///
/// # Errors
///
/// As `length_in`'s, for an unknown unit or a system without a linear unit.
pub(crate) fn length_factors(srid: i32, systems: Systems<'_>, name: &str) -> Result<(f64, f64)> {
    Ok((metres_per_unit(srid, systems)?, metres_per(name)?))
}

/// A length `value` of a value of SRID `srid` in the unit `name`.
pub(in super::super) fn length_in(value: f64, (srid, systems): (i32, Systems<'_>), name: &str) -> Result<f64> {
    Ok(units::convert(value, metres_per_unit(srid, systems)?, metres_per(name)?))
}

/// An area `value` of a value of SRID `srid` in the square of unit `name`.
pub(super) fn area_in(value: f64, (srid, systems): (i32, Systems<'_>), name: &str) -> Result<f64> {
    Ok(units::convert_area(value, metres_per_unit(srid, systems)?, metres_per(name)?))
}

/// A length `value` in the unit `name` as numbers of a value of SRID
/// `srid`, which a buffer's distance is.
pub(in super::super) fn length_of(value: f64, (srid, systems): (i32, Systems<'_>), name: &str) -> Result<f64> {
    Ok(units::convert(value, metres_per(name)?, metres_per_unit(srid, systems)?))
}
