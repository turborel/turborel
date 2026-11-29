//! [ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §15, §21] Linear referencing
//! in SQL (RULES.md D131). The thirteen types are kinds of type built in
//! (`sql/kind.rs`). Each routine of §15 is a function of its name
//! (`sql/routines.rs`). A method `v.m(args)` and a constructor `NEW
//! T(args)` invoke the function of their name with SELF first (D87). The
//! procedures and queries of the §21 catalog are in `sql/catalog.rs`.
//!
//! The routines of a name are one function (`sql/dispatch.rs`), which
//! takes the routine whose parameters its arguments' declared types fit,
//! and, as it runs, the one whose parameters its values fit. A name a
//! geometry routine has too, ST_Point, is one function of both, the
//! geometry routine invoked of arguments no linear referencing routine
//! takes.

mod args;
mod catalog;
mod dispatch;
mod kind;
mod routine;
mod routines;

use std::sync::Arc;

pub use super::MAX_ARRAY;
pub use catalog::procedures;
pub use kind::{data_type_of, kinds, of_data_type};

use super::{Catalog, LrKind, LrValue, STANDARD, from_gml, from_text, from_text_or_gml, linear_units};
use crate::error::{Result, SqlError, SqlState};
use crate::functions::ScalarFunction;
use crate::spatial::formats::gml::Srs;
use crate::system::SRS_SEED;
use crate::value::Value;
use args::{Args, text_of};

/// ST_MaxLRMNameLength [§15.1.1 DR3].
pub const LRM_NAME_LENGTH: u32 = 128;
/// ST_MaxUnitNameLength [§15.1.1 DR4], as ST_UNITS_OF_MEASURE's
/// UNIT_NAME has it [§20.4 DR1].
pub const UNIT_LENGTH: u32 = 64;
/// ST_MaxConstraintLength [§15.1.1 DR5].
pub const CONSTRAINT_LENGTH: u32 = 256;
/// The length of ST_LRMType and ST_LEType, CHARACTER VARYING(128)
/// [§15.1.1].
pub const TYPE_LENGTH: u32 = 128;
/// The length of a referent's type, ST_PrivateReferentType CHARACTER
/// VARYING(30) [§15.10.1].
pub const REFERENT_TYPE_LENGTH: u32 = 30;
/// ST_MaxFeatureIDLength [§15.3.1 DR4].
pub const FEATURE_ID_LENGTH: u32 = 128;
/// ST_MaxReferentNameLength [§15.10.1 DR1], the length of a referent's
/// name.
pub const NAME_LENGTH: u32 = 128;
/// ST_MaxTopologyOrNetworkName [§15.5.1 DR1]. It equals ST_MaxTopologyName
/// and ST_MaxNetworkName, which are both the most an identifier has, so
/// either name fits.
pub const TOPO_OR_NET_NAME_LENGTH: u32 = 128;
/// ST_MaxDescriptionLength, as §20.3's.
pub const DESCRIPTION_LENGTH: u32 = crate::system::SRS_DESCRIPTION_LENGTH;

/// The functions `existing` with the routines of §15 added, one function
/// of each name. A function of `existing` of the same name, a geometry
/// routine, runs of the arguments no routine of §15 takes.
pub fn with_functions(mut existing: Vec<Arc<dyn ScalarFunction>>) -> Vec<Arc<dyn ScalarFunction>> {
    let mut names: Vec<&'static str> = routines::all().map(|r| r.name).collect();
    names.sort_unstable();
    names.dedup();
    for name in names {
        let fallback = existing.iter().position(|f| f.name() == name).map(|at| existing.swap_remove(at));
        existing.push(Arc::new(dispatch::LrFunction::new(name, fallback)));
    }
    existing
}

/// The names of the routines of §15, one for each routine.
#[cfg(test)]
pub fn routines_names() -> Vec<&'static str> {
    routines::all().map(|r| r.name).collect()
}

/// The value of the stored form `bytes` of a linear referencing value.
pub fn stored_value(bytes: &[u8]) -> Option<Value> {
    LrValue::decode(bytes).ok().and_then(|v| kind::to_value(&v).ok())
}

/// [§20.3] The reference systems supplied, as a geometry of GML names one
/// in its srsName, by SRTEXT or by `AUTHORITY:CODE`.
struct SeededSrs;

impl Srs for SeededSrs {
    fn by_text(&self, text: &str) -> Option<i32> {
        SRS_SEED.iter().find(|s| s.definition == text).map(|s| s.id)
    }

    fn by_code(&self, authority: &str, code: &str) -> Option<i32> {
        SRS_SEED.iter().find(|s| s.organization.eq_ignore_ascii_case(authority) && s.id.to_string() == code).map(|s| s.id)
    }

    fn name(&self, srid: i32) -> Option<String> {
        SRS_SEED.iter().find(|s| s.id == srid).map(|s| format!("{}:{}", s.organization, s.id))
    }
}

/// The value of `text`, a well-known text or GML representation of a
/// value of `kind`, as a cast or a store assignment reads it. It is read
/// with the units supplied and no catalog.
///
/// # Errors
///
/// As `from_text_or_gml`.
fn read_text(text: &str, kind: LrKind) -> Result<LrValue> {
    let units = linear_units();
    from_text_or_gml(text.trim_end_matches(' '), kind, &Catalog::of_units(&units), &SeededSrs)
}

/// The text of argument 0 of a null-call routine.
fn text_arg(a: &Args<'_>) -> Result<String> {
    let v = a.values.first().unwrap_or(&Value::Null);
    Ok(text_of(v)?.unwrap_or_default())
}

/// [§15.1.2 Description 2 and its peers] The constructor of one CHARACTER
/// LARGE OBJECT, which gives the value of its well-known text or GML
/// representation.
///
/// # Errors
///
/// As `from_text_or_gml`.
fn from_text_or_gml_arg(a: &Args<'_>, kind: LrKind) -> Result<Value> {
    let read = from_text_or_gml(&text_arg(a)?, kind, &a.catalog, &SeededSrs).map_err(|e| of_function(e, kind));
    kind::to_value(&read?)
}

/// [§15.1.11 and its peers] The function of the well-known text.
///
/// # Errors
///
/// As `from_text`.
fn from_text_arg(a: &Args<'_>, kind: LrKind) -> Result<Value> {
    kind::to_value(&from_text(&text_arg(a)?, kind, &a.catalog)?)
}

/// [§15.1.12 and its peers] The function of the GML representation.
///
/// # Errors
///
/// As `from_gml`.
fn from_gml_arg(a: &Args<'_>, kind: LrKind) -> Result<Value> {
    let read = from_gml(&text_arg(a)?, kind, &a.catalog, &SeededSrs).map_err(|e| of_function(e, kind));
    kind::to_value(&read?)
}

/// The function of the GML representation of `kind`, if it has one.
fn gml_function(kind: LrKind) -> Option<&'static str> {
    match kind {
        LrKind::Lrm => Some("§15.1.12"),
        LrKind::LinearElement => Some("§15.2.10"),
        LrKind::LrFeature => Some("§15.3.6"),
        LrKind::LrCurve => Some("§15.4.7"),
        LrKind::LrDirectedEdge => Some("§15.5.7"),
        LrKind::PositionExp => Some("§15.6.10"),
        LrKind::DistanceExp => Some("§15.9.12"),
        LrKind::LrMeasure
        | LrKind::StartValue
        | LrKind::Referent
        | LrKind::LatOffsetExp
        | LrKind::VerOffsetExp
        | LrKind::VectorOffsetExp => None,
    }
}

/// `e`, citing Description 2a of the function of the GML representation
/// of `kind` if it is an invalid GML representation (2FF24). The reader
/// does not know which function called it.
fn of_function(e: SqlError, kind: LrKind) -> SqlError {
    let Some(clause) = gml_function(kind) else { return e };
    if e.sqlstate() != SqlState::SPATIAL_INVALID_GML {
        return e;
    }
    let msg = format!("[{STANDARD} {clause} Description 2a] {}", e.msg.split_once("] ").map_or(e.msg.as_str(), |(_, detail)| detail));
    SqlError { msg, ..e }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §15.4.7
    /// Description 2a, §15.1.12] An invalid GML representation (2FF24)
    /// read by ST_LRCurveFromGML cites that function. Another error keeps
    /// its own. Regression test: every such error cited §15.1.12,
    /// the function of an LRM.
    #[test]
    fn invalid_gml_cites_the_function_called() {
        let units = linear_units();
        let e = from_gml("<LinearElement/>", LrKind::LrCurve, &Catalog::of_units(&units), &SeededSrs).unwrap_err();
        let cited = of_function(e, LrKind::LrCurve);
        assert_eq!(cited.sqlstate(), SqlState::SPATIAL_INVALID_GML);
        let prefix = "[ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §15.4.7 Description 2a] invalid GML representation";
        assert!(cited.msg.starts_with(prefix), "{}", cited.msg);
        let other = SqlError::new(crate::error::Code::Data, "[ISO/IEC 9075-2:2023 §9.2 GR3] another");
        assert_eq!(of_function(other, LrKind::LrCurve).rule.as_deref(), Some("ISO/IEC 9075-2:2023 §9.2 GR3"));
        assert!(of_function(cited, LrKind::LrMeasure).msg.starts_with(prefix));
    }
}
