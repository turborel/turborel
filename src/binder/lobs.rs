//! [ISO/IEC 9075-2:2023 §8.2, §9.11] Equality operations of large objects,
//! bound as comparisons of their proxies (`functions/lobs.rs`). A large
//! object is read to be compared, which may fail, and is in no bucket, so
//! it is compared by calls no hash join, index probe or scan takes as a
//! key (RULES.md D79).
//!
//! A structured type ordered by STATE compares its values by their
//! attributes [§9.10 GR2e], so one whose attributes may hold a large
//! object is compared by proxies too. Its declared type names it and its
//! supertypes alone (RULES.md D81), so its attributes, and those of each
//! subtype a value of it may be of, are resolved in the catalog as the
//! comparison is bound (`lob_held`).

use std::sync::Arc;

use crate::catalog::{OrderingCategory, QualifiedName, udt_qualified};
use crate::db::State;
use crate::functions::ScalarRef;
use crate::functions::lobs::{LobProxy, Side};
use crate::logical::Expr;
use crate::value::DataType;
use crate::value::collation::CollationRef;
use crate::value::types::StructuredType;

/// `a` and `b`, operands of types `t` and `u` of an equality operation, as
/// their proxies, if either may hold a large object (`lob_held`), told
/// equal under `collation` if they are character strings; none of others,
/// compared as they are.
pub(super) fn proxied(
    db: &State,
    (a, b): (&Expr, &Expr),
    (t, u): (&DataType, &DataType),
    collation: Option<&CollationRef>,
) -> Option<(Expr, Expr)> {
    if !lob_held(db, t) && !lob_held(db, u) {
        return None;
    }
    let collation = collation.filter(|_| t.is_character() && u.is_character()).cloned();
    let call = |side| Expr::Call(ScalarRef(Arc::new(LobProxy::new(side, collation.clone()))), vec![a.clone(), b.clone()]);
    Some((call(Side::First), call(Side::Second)))
}

/// [ISO/IEC 9075-2:2023 §4.2.4, §9.10 GR2e] Whether a value of `t` may
/// hold a large object an equality operation reads. It may if `t` is
/// LOB-ordered, or holds a structured type ordered by STATE of which an
/// attribute's type may, of the type or of a subtype of it, as `db`'s
/// catalog describes them. A type ordered by MAP or RELATIVE is compared
/// by its function, which reads its attributes itself.
pub(super) fn lob_held(db: &State, t: &DataType) -> bool {
    let mut seen: Vec<&QualifiedName> = Vec::new();
    let mut work: Vec<&DataType> = vec![t];
    while let Some(u) = work.pop() {
        match u {
            DataType::Lob { .. } => return true,
            DataType::Array(a) => work.push(&a.element),
            DataType::Multiset(m) => work.push(&m.element),
            DataType::Row(r) => work.extend(r.fields.iter().map(|f| &f.data_type)),
            DataType::Distinct(d) => work.push(&d.source),
            DataType::Structured(s) => stated(db, s, (&mut seen, &mut work)),
            DataType::Character { .. }
            | DataType::Varying { .. }
            | DataType::Exact { .. }
            | DataType::Approximate { .. }
            | DataType::DecFloat { .. }
            | DataType::Binary { .. }
            | DataType::VarBinary { .. }
            | DataType::Boolean
            | DataType::Date
            | DataType::Time { .. }
            | DataType::Timestamp { .. }
            | DataType::Interval(_)
            | DataType::Reference(_)
            | DataType::Json
            | DataType::Extension(_)
            | DataType::Xml(_) => {}
        }
    }
    false
}

/// Of `s`, a structured type ordered by STATE, the types of the attributes
/// of it and of each of its subtypes in `db`'s catalog not `seen` yet,
/// added to `work`. None of a type ordered otherwise, or of none.
fn stated<'d>(db: &'d State, s: &StructuredType, (seen, work): (&mut Vec<&'d QualifiedName>, &mut Vec<&'d DataType>)) {
    // [§4.13] Its ordering is its maximal supertype's.
    let top = udt_qualified(s.supertypes.last().unwrap_or(&s.name));
    if !db.catalog.ordering(&top).is_some_and(|o| matches!(o.category, OrderingCategory::State(_))) {
        return;
    }
    let name = udt_qualified(&s.name);
    for d in db.catalog.structured_types() {
        if (d.name == name || d.supertypes.contains(&s.name)) && !seen.contains(&&d.name) {
            seen.push(&d.name);
            work.extend(d.attributes.iter().map(|a| &a.data_type));
        }
    }
}
