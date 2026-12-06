//! \[EXTENSION\] The statements of a script of the family texts (RULES.md
//! D4160, D4174, D4175). These are the objects the catalog keeps as the
//! text that defined them. They are views, SQL-invoked routines, SQL-server
//! modules, triggers and assertions, with the registered XML Schemas and
//! XQuery modules. Each is written as its kept text says, after a SET
//! SCHEMA that makes the names it writes without a schema resolve in the
//! schema they resolved in as it was defined (D4174). Triggers and
//! assertions come after the rows are loaded, so a trigger does not fire
//! and an assertion is not checked as they are (D4163).

mod routines;

use super::{Cx, Item, Phase, Script, Space, ident, literal, qualified};
use crate::catalog::{CheckLevels, ConstraintKind, Horizon, QualifiedName, TypedDesc, ViewDesc, XQueryModuleDesc, XmlSchemaDesc};
use crate::error::Result;
use crate::value::DataType;

/// Adds the statements of the family to `script`.
///
/// # Errors
///
/// None, as every statement is made from what the catalog keeps.
#[expect(clippy::unnecessary_wraps, reason = "every family's statements are added by a function of this signature")]
pub(super) fn add(cx: &Cx<'_>, script: &mut Script) -> Result<()> {
    xml(cx, script);
    views(cx, script);
    routines::add(cx, script);
    assertions(cx, script);
    Ok(())
}

/// What a kept text's horizon needs. These are the routines it invokes,
/// by their specific names, and the registered XML Schemas and XQuery
/// modules it indicates.
fn horizon_needs(h: &Horizon) -> Vec<(Space, QualifiedName)> {
    let routines = h.routines.iter().flatten().map(|r| (Space::Routine, r.clone()));
    let schemas = h.xml_schemas.iter().map(|x| (Space::XmlSchema, x.clone()));
    let modules = h.xquery_modules.iter().map(|x| (Space::XQueryModule, x.clone()));
    routines.chain(schemas).chain(modules).collect()
}

/// The tables and views `reads` names, as needs.
fn relations(reads: &[QualifiedName]) -> impl Iterator<Item = (Space, QualifiedName)> + '_ {
    reads.iter().map(|t| (Space::Relation, t.clone()))
}

/// The views, each a CREATE VIEW of its query as kept.
fn views(cx: &Cx<'_>, script: &mut Script) {
    for v in cx.st.catalog.views() {
        if !cx.holds(&v.name.auth) {
            continue;
        }
        let mut item = Item::new(Phase::Before, "VIEW", view_sql(cx, v))
            .defining(Space::Relation, &v.name)
            .needing_all(relations(&v.reads))
            .needing_all(horizon_needs(&v.horizon))
            .naming(&v.names)
            .acted_by(cx.acting(&v.name.auth));
        if let Some(t) = &v.typed {
            item = item.needing(Space::Type, &t.udt).needing_all(t.supertable.iter().map(|s| (Space::Relation, s.clone())));
        }
        script.push(item);
    }
}

/// The CREATE VIEW of `v`. A view of no type names its columns, so they
/// are named as they are whatever its query would name them [ISO/IEC
/// 9075-2:2023 §11.32].
fn view_sql(cx: &Cx<'_>, v: &ViewDesc) -> String {
    let shape = if let Some(t) = &v.typed {
        typed_clause(cx, v, t)
    } else {
        let columns: Vec<String> = v.columns.iter().map(|c| ident(&c.name)).collect();
        format!(" ({})", columns.join(", "))
    };
    let check = match v.check_option {
        Some(CheckLevels::Cascaded) => " WITH CASCADED CHECK OPTION",
        Some(CheckLevels::Local) => " WITH LOCAL CHECK OPTION",
        None => "",
    };
    format!("CREATE VIEW {}{shape} AS {}{check}", qualified(&v.name), v.query)
}

/// The `<referenceable view specification>` of `v`, of type and superview
/// `t` [ISO/IEC 9075-2:2023 §11.32]. A view under none names its
/// self-referencing column and its generation, and a subview inherits
/// them. Each other column of a reference type names its scope, but one
/// a subview's column has as its superview's column of its name has it,
/// which it inherits.
fn typed_clause(cx: &Cx<'_>, v: &ViewDesc, t: &TypedDesc) -> String {
    let mut sql = format!(" OF {}", qualified(&t.udt));
    let mut elements = Vec::new();
    let inherited = t.supertable.as_ref().and_then(|s| cx.st.catalog.view(s));
    if let Some(under) = &t.supertable {
        sql = format!("{sql} UNDER {}", qualified(under));
    } else {
        elements.push(format!("REF IS {} {}", ident(&t.self_referencing), t.generation.name()));
    }
    for c in v.columns.iter().skip(1) {
        let Some(scope) = scope_of(&c.data_type) else { continue };
        let theirs = inherited.and_then(|s| s.columns.iter().find(|o| o.name == c.name)).and_then(|o| scope_of(&o.data_type));
        if theirs.as_ref() != Some(&scope) {
            elements.push(format!("{} WITH OPTIONS SCOPE {}", ident(&c.name), qualified(&scope)));
        }
    }
    if elements.is_empty() { sql } else { format!("{sql} ({})", elements.join(", ")) }
}

/// The scope of `t`, a reference type's table, none of another type or
/// of a reference type of none.
fn scope_of(t: &DataType) -> Option<QualifiedName> {
    let DataType::Reference(r) = t else { return None };
    r.scope.as_ref().map(|s| QualifiedName { auth: s.schema.clone(), ident: s.name.clone() })
}

/// The assertions, each a CREATE ASSERTION of its search condition as
/// kept and its deferral, after the rows [ISO/IEC 9075-2:2023 §11.47].
fn assertions(cx: &Cx<'_>, script: &mut Script) {
    for a in cx.st.catalog.assertions() {
        let ConstraintKind::Check { text, names, reads, horizon } = &a.kind else { continue };
        if !cx.holds(&a.name.auth) {
            continue;
        }
        let deferral = match (a.attributes.deferrable, a.attributes.initially_deferred) {
            (true, true) => " DEFERRABLE INITIALLY DEFERRED",
            (true, false) => " DEFERRABLE INITIALLY IMMEDIATE",
            (false, _) => "",
        };
        let sql = format!("CREATE ASSERTION {} CHECK ({text}){deferral}", qualified(&a.name));
        let item = Item::new(Phase::After, "ASSERTION", sql)
            .defining(Space::Other, &a.name)
            .needing_all(relations(reads))
            .needing_all(horizon_needs(horizon))
            .naming(names)
            .acted_by(cx.acting(&a.name.auth));
        script.push(item);
    }
}

/// The registered XML Schemas and XQuery modules, each registered again
/// of its document or text as kept.
fn xml(cx: &Cx<'_>, script: &mut Script) {
    let catalog = &cx.st.catalog;
    for x in catalog.xml_schemas().into_iter().filter(|x| cx.holds(&x.name.auth)) {
        let item = Item::new(Phase::Before, "XML SCHEMA", xml_schema_sql(x))
            .defining(Space::XmlSchema, &x.name)
            .needing_all(x.uses.iter().map(|u| (Space::XmlSchema, u.clone())))
            .acted_by(cx.acting(&x.name.auth));
        script.push(item);
    }
    for m in catalog.xquery_modules().into_iter().filter(|m| cx.holds(&m.name.auth)) {
        let item = Item::new(Phase::Before, "XQUERY MODULE", xquery_module_sql(m))
            .defining(Space::XQueryModule, &m.name)
            .needing_all(m.modules.iter().map(|u| (Space::XQueryModule, u.clone())))
            .needing_all(m.xml_schemas.iter().map(|u| (Space::XmlSchema, u.clone())))
            .acted_by(cx.acting(&m.name.auth));
        script.push(item);
    }
}

/// The LOCATION clause of `location`, none if it is empty, as no LOCATION
/// written makes it.
fn location(location: &str) -> String {
    if location.is_empty() { String::new() } else { format!(" LOCATION {}", literal(location)) }
}

/// The CREATE XML SCHEMA of `x`, its document a character string, so it
/// is kept as written.
fn xml_schema_sql(x: &XmlSchemaDesc) -> String {
    format!("CREATE XML SCHEMA {}{} AS {}", qualified(&x.name), location(&x.location), document(&x.document))
}

/// `text` as a character string. No `<character string literal>` holds a
/// line end, so one with line ends is the concatenation of the literals
/// between them and of each line end. That is the string of its code
/// point that fn:codepoints-to-string gives [XQueryFO §7.2], by XMLQUERY
/// [ISO/IEC 9075-14:2006 draft §6.18], cast to a character string by
/// XMLCAST [§6.6].
fn document(text: &str) -> String {
    let mut pieces = Vec::new();
    let mut part = String::new();
    for c in text.chars() {
        if c == '\n' || c == '\r' {
            pieces.push(literal(&part));
            part.clear();
            pieces.push(format!(
                "XMLCAST(XMLQUERY('codepoints-to-string({})' RETURNING SEQUENCE BY REF EMPTY ON EMPTY) AS VARCHAR(1))",
                u32::from(c)
            ));
        } else {
            part.push(c);
        }
    }
    pieces.push(literal(&part));
    pieces.join(" || ")
}

/// The CREATE XQUERY MODULE of `m`, its text a character string literal,
/// as it was registered.
fn xquery_module_sql(m: &XQueryModuleDesc) -> String {
    format!("CREATE XQUERY MODULE {}{} AS {}", qualified(&m.name), location(&m.location), literal(&m.text))
}
