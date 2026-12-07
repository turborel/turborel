//! \[EXTENSION\] The CREATE TYPE of each user-defined type (RULES.md D4172).
//! A distinct type is written with its source and the names of its two
//! cast functions, a structured type with its supertype, its own
//! attributes, its instantiability, finality and reference type
//! representation. Each is written with its method specifications, whose
//! bodies are the SQL-invoked methods the family texts writes, each needing
//! the type. The routines a type's definition makes with it, its cast
//! functions, constructor, observers and mutators, are defined by its item
//! [ISO/IEC 9075-2:2023 §11.51 GR2, GR3].

use super::super::{Cx, Item, Phase, Script, Space, ident, qualified};
use super::{collation_need, in_schema, type_needs};
use crate::ast::{DataAccess, MethodKind};
use crate::catalog::{AttributeDesc, MethodSpecDesc, QualifiedName, RefRepresentation, StructuredDesc, UserTypeDesc};

/// Adds the CREATE TYPE of each user-defined type of a schema scripted.
pub(super) fn add(cx: &Cx<'_>, script: &mut Script) {
    for d in cx.st.catalog.user_types() {
        if cx.holds(&d.name.auth) {
            script.push(distinct(cx, d));
        }
    }
    for s in cx.st.catalog.structured_types() {
        if cx.holds(&s.name.auth) {
            script.push(structured(cx, s));
        }
    }
}

/// The CREATE TYPE of the distinct type `d`.
fn distinct(cx: &Cx<'_>, d: &UserTypeDesc) -> Item {
    let mut sql = format!(
        "CREATE TYPE {} AS {} FINAL CAST (SOURCE AS DISTINCT) WITH {} CAST (DISTINCT AS SOURCE) WITH {}",
        qualified(&d.name),
        d.source,
        ident(&d.to_distinct.name),
        ident(&d.to_source.name)
    );
    sql.push_str(&methods(&d.methods));
    let in_its = |specific: &str| QualifiedName { auth: d.name.auth.clone(), ident: specific.to_owned() };
    let mut needs = type_needs(&d.source, Some(&d.name));
    needs.extend(method_needs(&d.methods, &d.name));
    let item = Item::new(Phase::Before, "TYPE", sql)
        .of(&d.name)
        .defining(Space::Type, &d.name)
        .defining(Space::Routine, &in_its(&d.to_distinct.specific))
        .defining(Space::Routine, &in_its(&d.to_source.specific))
        .needing_all(needs);
    in_schema(cx, item, &d.name)
}

/// The CREATE TYPE of the structured type `s`, its own attributes alone,
/// as it inherits the others.
fn structured(cx: &Cx<'_>, s: &StructuredDesc) -> Item {
    let mut sql = format!("CREATE TYPE {}", qualified(&s.name));
    let mut needs = Vec::new();
    if let Some(sup) = &s.supertype {
        sql.push_str(" UNDER ");
        sql.push_str(&qualified(sup));
        needs.push((Space::Type, sup.clone()));
    }
    let own: Vec<&AttributeDesc> = s.attributes.iter().filter(|a| a.defined_by == s.name).collect();
    if !own.is_empty() {
        let written: Vec<String> = own.iter().map(|a| attribute(a)).collect();
        sql.push_str(" AS (");
        sql.push_str(&written.join(", "));
        sql.push(')');
    }
    sql.push_str(if s.instantiable { " INSTANTIABLE" } else { " NOT INSTANTIABLE" });
    sql.push_str(if s.is_final { " FINAL" } else { " NOT FINAL" });
    if s.supertype.is_none() {
        sql.push_str(&reference(s));
    }
    sql.push_str(&methods(&s.methods));
    let mut item = Item::new(Phase::Before, "TYPE", sql).of(&s.name).defining(Space::Type, &s.name);
    let in_its = |specific: &str| QualifiedName { auth: s.name.auth.clone(), ident: specific.to_owned() };
    for routine in s.constructor.iter().chain(own.iter().flat_map(|a| [&a.observer, &a.mutator])) {
        item = item.defining(Space::Routine, &in_its(&routine.specific));
    }
    for a in &own {
        needs.extend(type_needs(&a.data_type, Some(&s.name)));
        needs.extend(a.collation.as_ref().and_then(|c| collation_need(cx, c)));
    }
    needs.extend(method_needs(&s.methods, &s.name));
    in_schema(cx, item.needing_all(needs), &s.name)
}

/// The `<attribute definition>` of `a`.
fn attribute(a: &AttributeDesc) -> String {
    let mut sql = format!("{} {}", ident(&a.name), a.data_type);
    if let Some(default) = &a.default {
        sql.push_str(" DEFAULT ");
        sql.push_str(default);
    }
    if let Some(c) = &a.collation {
        sql.push_str(" COLLATE ");
        sql.push_str(&qualified(c));
    }
    sql
}

/// The `<reference type specification>` of the maximal supertype `s`, and
/// the names of its casts to and from its reference type if it is user
/// defined. One system generated is the default, so it is not written.
fn reference(s: &StructuredDesc) -> String {
    let mut sql = match &s.reference {
        RefRepresentation::System => String::new(),
        RefRepresentation::User(t) => format!(" REF USING {t}"),
        RefRepresentation::Derived(names) => {
            format!(" REF FROM ({})", names.iter().map(|n| ident(n)).collect::<Vec<_>>().join(", "))
        }
    };
    if let (RefRepresentation::User(_), Some((to_ref, to_source))) = (&s.reference, &s.ref_casts) {
        sql.push_str(" CAST (SOURCE AS REF) WITH ");
        sql.push_str(&ident(to_ref));
        sql.push_str(" CAST (REF AS SOURCE) WITH ");
        sql.push_str(&ident(to_source));
    }
    sql
}

/// The `<method specification list>` of `specs`, after a space, or
/// nothing if there are none.
fn methods(specs: &[MethodSpecDesc]) -> String {
    if specs.is_empty() {
        return String::new();
    }
    format!(" {}", specs.iter().map(method).collect::<Vec<_>>().join(", "))
}

/// The `<method specification>` of `m`. An overriding one has only its
/// name, parameters, result and specific name. SELF AS RESULT follows the
/// specific name, as the parser reads it.
fn method(m: &MethodSpecDesc) -> String {
    let parameters: Vec<String> = m
        .parameters
        .iter()
        .map(|p| if p.name.is_empty() { p.data_type.to_string() } else { format!("{} {}", ident(&p.name), p.data_type) })
        .collect();
    let head = format!("METHOD {} ({}) RETURNS {} SPECIFIC {}", ident(&m.name), parameters.join(", "), m.returns, qualified(&m.specific));
    if m.overrides.is_some() {
        return format!("OVERRIDING {head}");
    }
    let kind = match m.kind {
        MethodKind::Instance => "INSTANCE",
        MethodKind::Static => "STATIC",
        MethodKind::Constructor => "CONSTRUCTOR",
    };
    let self_as = if m.self_as_result { " SELF AS RESULT" } else { "" };
    let deterministic = if m.deterministic { "DETERMINISTIC" } else { "NOT DETERMINISTIC" };
    let access = match m.access {
        DataAccess::Contains => "CONTAINS SQL",
        DataAccess::Reads => "READS SQL DATA",
        DataAccess::Modifies => "MODIFIES SQL DATA",
    };
    let null_call = if m.null_call { "RETURNS NULL ON NULL INPUT" } else { "CALLED ON NULL INPUT" };
    format!("{kind} {head}{self_as} {deterministic} {access} {null_call}")
}

/// The types the parameters and results of `specs` need, but `own`, the
/// type they are of.
fn method_needs(specs: &[MethodSpecDesc], own: &QualifiedName) -> Vec<(Space, QualifiedName)> {
    let types = specs.iter().flat_map(|m| m.parameters.iter().map(|p| &p.data_type).chain([&m.returns]));
    types.flat_map(|t| type_needs(t, Some(own))).collect()
}
