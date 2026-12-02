//! \[TOOL\] Which anomalies each isolation level excludes (RULES.md D1886).
//!
//! [ISO/IEC 9075-2:2023 §4.43.4] says every level runs each transaction
//! completely or not at all and loses no update, and Table 11 says which
//! of the phenomena P1, P2 and P3 each level makes not possible. Adya's
//! thesis §4 generalizes them to the graph. Dirty writes, G0, are
//! excluded at every level, as an update a later write undoes is lost.
//! P1, a read of what a transaction never committed, is G1a, G1b and G1c,
//! excluded from READ COMMITTED up. P2, a read made again finding another
//! transaction's change, is a cycle in which one transaction's reads
//! straddle another's commit, one read-write edge, G-single, excluded
//! from REPEATABLE READ up. Read skew is one too, and so is a bank's audit
//! reading a total that never was. P3 and the rest, cycles of two
//! read-write edges or more such as write skew, are G2, excluded only at
//! SERIALIZABLE, as NOTE 98 says its exclusions follow from being
//! serializable. Data lost or made up is an anomaly at every level.
//!
//! In a history of mixed levels an edge is kept for a class only if its
//! reader's level excludes the class, as in Adya's mixed serialization
//! graph (§4.4). A write-write edge is kept always.

use super::{Class, Kind, Level};

/// Whether `level` excludes `class`.
pub(super) fn excludes(level: Level, class: Class) -> bool {
    match class {
        Class::G0 | Class::Garbage | Class::Duplicate | Class::Incompatible => true,
        Class::G1a | Class::G1b | Class::G1c => level >= Level::ReadCommitted,
        Class::GSingle | Class::Total => level >= Level::RepeatableRead,
        Class::G2 => level >= Level::Serializable,
    }
}

/// Whether an edge of `kind`, whose reader runs at `level`, is kept in a
/// search for `class`, when levels are heeded. A write-read edge counts as
/// G1c's, a read-write edge as the class searched.
pub(super) fn kept(kind: Kind, level: Level, class: Class) -> bool {
    match kind {
        Kind::WriteWrite => true,
        Kind::WriteRead => excludes(level, Class::G1c),
        Kind::ReadWrite => excludes(level, class),
    }
}
