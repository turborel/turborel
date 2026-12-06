//! \[EXTENSION\] The CREATE CAST, CREATE ORDERING and CREATE TRANSFORM of
//! each user-defined cast, ordering and transform (RULES.md D4172). Each
//! names its functions by their specific names, so each needs the routines
//! it names as well as its types. A distinct type's definition gives it an
//! ordering by its function to its source [ISO/IEC 9075-2:2023 §11.51
//! GR2c]. That one is not written, and if the type has another, or none,
//! a DROP ORDERING first drops the one its CREATE TYPE gives.

use super::super::{Cx, Item, Phase, Script, Space, ident, qualified};
use super::{in_schema, type_needs};
use crate::ast::OrderingForm;
use crate::catalog::{CastDesc, OrderingCategory, OrderingDesc, QualifiedName, TransformGroupDesc, UserTypeDesc};
use crate::value::DataType;

/// Adds the statements of the casts, orderings and transforms of the
/// schemas scripted.
pub(super) fn add(cx: &Cx<'_>, script: &mut Script) {
    for c in cx.st.catalog.casts() {
        if cx.holds(&c.function.auth) {
            script.push(cast(cx, c));
        }
    }
    for d in cx.st.catalog.user_types() {
        let implied = implied_ordering(d);
        if cx.holds(&d.name.auth) && implied.is_some() && implied.as_ref() != cx.st.catalog.ordering(&d.name) {
            let sql = format!("DROP ORDERING FOR {} RESTRICT", qualified(&d.name));
            let item = Item::new(Phase::Before, "ORDERING", sql).of(&d.name).needing(Space::Type, &d.name);
            script.push(in_schema(cx, item.defining(Space::Other, &dropped(&d.name)), &d.name));
        }
    }
    for o in cx.st.catalog.orderings() {
        let implied = cx.st.catalog.user_type(&o.udt).and_then(implied_ordering);
        if cx.holds(&o.udt.auth) && implied.as_ref() != Some(o) {
            script.push(ordering(cx, o, implied.is_some()));
        }
    }
    for (udt, groups) in cx.st.catalog.all_transforms() {
        if cx.holds(&udt.auth) && !groups.is_empty() {
            script.push(transform(cx, udt, groups));
        }
    }
}

/// The name, among those of `Space::Other`, of the dropping of the ordering
/// the definition of the distinct type `udt` gives.
fn dropped(udt: &QualifiedName) -> QualifiedName {
    QualifiedName { auth: udt.auth.clone(), ident: format!("ORDERING OF {}", udt.ident) }
}

/// The ordering the definition of the distinct type `d` gives it, by MAP
/// of its function to its source, EQUALS ONLY of a large object source,
/// and none of a collection or XML source [ISO/IEC 9075-2:2023 §11.51
/// GR2c] (RULES.md D69).
fn implied_ordering(d: &UserTypeDesc) -> Option<OrderingDesc> {
    if matches!(d.source, DataType::Array(_) | DataType::Multiset(_) | DataType::Xml(_)) {
        return None;
    }
    let form = if d.source.is_lob() { OrderingForm::Equals } else { OrderingForm::Full };
    let function = QualifiedName { auth: d.name.auth.clone(), ident: d.to_source.specific.clone() };
    Some(OrderingDesc { udt: d.name.clone(), form, category: OrderingCategory::Map(function) })
}

/// `name` written as the `<specific routine designator>` of a function.
fn designator(name: &QualifiedName) -> String {
    format!("SPECIFIC FUNCTION {}", qualified(name))
}

/// The CREATE CAST of `c`, made by the owner of its function's schema.
fn cast(cx: &Cx<'_>, c: &CastDesc) -> Item {
    let assignment = if c.assignment { " AS ASSIGNMENT" } else { "" };
    let sql = format!("CREATE CAST ({} AS {}) WITH {}{assignment}", c.source, c.target, designator(&c.function));
    let needs = type_needs(&c.source, None).into_iter().chain(type_needs(&c.target, None));
    let item = Item::new(Phase::Before, "CAST", sql).of(&c.function).needing(Space::Routine, &c.function).needing_all(needs);
    in_schema(cx, item, &c.function)
}

/// The CREATE ORDERING of `o`, after the drop of the ordering its type's
/// definition gave it if `replaces`. Of STATE, it makes its function.
fn ordering(cx: &Cx<'_>, o: &OrderingDesc, replaces: bool) -> Item {
    let form = match o.form {
        OrderingForm::Equals => "EQUALS ONLY",
        OrderingForm::Full => "ORDER FULL",
    };
    let category = match &o.category {
        OrderingCategory::Relative(f) => format!("RELATIVE WITH {}", designator(f)),
        OrderingCategory::Map(f) => format!("MAP WITH {}", designator(f)),
        OrderingCategory::State(Some(f)) => format!("STATE {}", qualified(f)),
        OrderingCategory::State(None) => "STATE".to_owned(),
    };
    let sql = format!("CREATE ORDERING FOR {} {form} BY {category}", qualified(&o.udt));
    let mut item = Item::new(Phase::Before, "ORDERING", sql).of(&o.udt).needing(Space::Type, &o.udt);
    item = match (&o.category, o.function()) {
        (OrderingCategory::State(_), Some(f)) => item.defining(Space::Routine, f),
        (OrderingCategory::Relative(_) | OrderingCategory::Map(_), Some(f)) => item.needing(Space::Routine, f),
        (OrderingCategory::State(_) | OrderingCategory::Relative(_) | OrderingCategory::Map(_), None) => item,
    };
    if replaces {
        item = item.needing(Space::Other, &dropped(&o.udt));
    }
    in_schema(cx, item, &o.udt)
}

/// The CREATE TRANSFORM of the transform groups `groups` of `udt`.
fn transform(cx: &Cx<'_>, udt: &QualifiedName, groups: &[TransformGroupDesc]) -> Item {
    let mut routines = Vec::new();
    let mut written = Vec::new();
    for g in groups {
        let mut elements = Vec::new();
        if let Some(f) = &g.to_sql {
            elements.push(format!("TO SQL WITH {}", designator(f)));
            routines.push((Space::Routine, f.clone()));
        }
        if let Some(f) = &g.from_sql {
            elements.push(format!("FROM SQL WITH {}", designator(f)));
            routines.push((Space::Routine, f.clone()));
        }
        written.push(format!("{} ({})", ident(&g.name), elements.join(", ")));
    }
    let sql = format!("CREATE TRANSFORM FOR {} {}", qualified(udt), written.join(" "));
    let item = Item::new(Phase::Before, "TRANSFORM", sql).of(udt).needing(Space::Type, udt).needing_all(routines);
    in_schema(cx, item, udt)
}
