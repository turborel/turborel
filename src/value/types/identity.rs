//! \[DESIGN\] Which kind of type a kind is, and which family a family is,
//! as each declares (RULES.md D3083). A kind is known by what it says it
//! is, never by the address of its static, as a static of no size has no
//! address of its own and may sit where another is.

use crate::geometry::model::Kind as GeometryKind;
use crate::geometry::support::Support;
use crate::spatial::lr::LrKind;

/// Which kind of type a kind is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Identity<'a> {
    /// A kind built in beyond the standard.
    Builtin(Builtin),
    /// Any other, known by the name it is registered by, which no two
    /// kinds of a database share (`TypeRegistry::add_kind`).
    Named(&'a str),
}

/// A kind built in beyond the standard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Builtin {
    /// VECTOR (RULES.md D93).
    Vector,
    /// A geometry type (`geometry/kind.rs`).
    Geometry(GeometryKind),
    /// A spatial support type (`geometry/support.rs`).
    Support(Support),
    /// A linear referencing type (`spatial/lr.rs`).
    LinearReferencing(LrKind),
    /// ST_TINElement.
    TinElement,
    /// UUID.
    Uuid,
    /// FULLTEXT.
    FullText,
    /// FT_PATTERN.
    FtPattern,
}

/// Which family a family is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FamilyIdentity {
    /// The geometry types.
    Geometries,
    /// The one spatial support type of a family of its own.
    Support(Support),
}

// The identities of the kinds built in (RULES.md R-TEST-1, D3083).
#[cfg(test)]
mod tests;
