//! \[DESIGN\] (RULES.md D1509) A function the binder made for one call,
//! as it holds what the call wrote, which no registry holds by a name. A
//! part of a query goes to another member of a replica group with what
//! made it, the call's own text and clauses and what the statement gave
//! its meaning, and the member makes it again as the binder made it
//! (`spread/fragment/calls.rs`).

use super::json::JsonCall;
use super::xml::{Evaluation, XmlQueryOf};

/// A function made for one call that a member makes again of what made it.
pub enum PerCall<'a> {
    /// [ISO/IEC 9075-2:2023 §8.23, §6.28, §6.35] JSON_EXISTS, JSON_VALUE or
    /// JSON_QUERY.
    Json(&'a JsonCall),
    /// [ISO/IEC 9075-14:2006 draft §8.4] XMLEXISTS, of its evaluation.
    XmlExists(&'a Evaluation),
    /// [ISO/IEC 9075-14:2006 draft §6.18] XMLQUERY RETURNING SEQUENCE.
    XmlQuery(&'a XmlQueryOf),
}
