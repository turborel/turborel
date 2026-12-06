//! \[EXTENSION\] The privileges of a script (RULES.md D4165, D4180). Each
//! privilege granted is granted again by a GRANT run as its grantor
//! [ISO/IEC 9075-2:2023 §12.2], so the copy keeps who granted what. It
//! comes after the object it is on, and before every statement of the
//! grantee's that needs it, as a view of another's table or a foreign key
//! to it does. A grant on future objects comes after every object, so it
//! grants nothing more than it did. A grantor that is a role grants it GRANTED BY CURRENT_ROLE, as
//! the owner acting as that role. A grant WITH GRANT OPTION, or WITH
//! HIERARCHY OPTION, is made so again. A grant by a grantee comes after
//! the grants that let it grant on the object. The privileges the system
//! grants an object's owner, those of grantor "_SYSTEM", are made again
//! by the object's definition, so none is written.
//!
//! These are the privileges on the tables and views and on their
//! columns, USAGE on domains, collations, sequence generators, types,
//! registered XML Schemas and XQuery modules, UNDER on structured types,
//! EXECUTE and DEBUG on routines, EXECUTE on modules and embedding models,
//! SELECT on property graphs (`grants/usage.rs`), and those on the future
//! objects of schemas (RULES.md D3030). A grant of SELECT on a
//! table/method pair is refused, as GRANT names its method by name and
//! types the catalog does not keep. The one character set has the
//! privilege of PUBLIC alone, which no statement grants, so none is
//! written of it.

mod usage;

use super::{Acting, Cx, Item, Phase, Script, Space, global, ident, qualified};
use crate::ast::{SchemaObjects, SchemaScope};
use crate::catalog::{Actions, ColumnDesc, QualifiedName, SYSTEM_GRANTOR};
use crate::error::{Code, Result, SqlError};

/// \[EXTENSION\] The kind of a row that grants a privilege.
const GRANT: &str = "GRANT";

/// One grant to write.
struct Grant<'a> {
    /// The object it is on, as GRANT names it after ON.
    on: String,
    /// The privileges, as GRANT lists them.
    privileges: String,
    /// The grantor.
    grantor: &'a str,
    /// The grantee, or none for PUBLIC.
    grantee: Option<&'a str>,
    /// WITH GRANT OPTION.
    grantable: bool,
    /// WITH HIERARCHY OPTION.
    hierarchy: bool,
}

/// Adds the grants of the privileges on what is scripted, and then the
/// setting that makes the database read only, last of all.
///
/// # Errors
///
/// None; the result is alike for every family.
pub(super) fn add(cx: &Cx<'_>, script: &mut Script) -> Result<()> {
    tables(cx, script)?;
    usage::add(cx, script);
    future(cx, script);
    super::database::read_only(cx, script);
    Ok(())
}

/// The space of the authorization identifier `who`, a role's or a user's.
fn space_of(cx: &Cx<'_>, who: &str) -> Space {
    if cx.st.catalog.roles().is_role(who) { Space::Role } else { Space::User }
}

/// The name of the grants on `on` to `grantee`, which a grant by that
/// grantee on it needs.
fn grants_to(on: &str, grantee: &str) -> QualifiedName {
    QualifiedName { auth: format!("GRANT ON {on}"), ident: grantee.to_owned() }
}

/// The words GRANT names an object of each space by, before its name,
/// as `on` begins (`grants/usage.rs`).
const OBJECT_WORDS: [(&str, Space); 11] = [
    ("TABLE ", Space::Relation),
    ("DOMAIN ", Space::Domain),
    ("COLLATION ", Space::Collation),
    ("SEQUENCE ", Space::Sequence),
    ("SPECIFIC ROUTINE ", Space::Routine),
    ("MODULE ", Space::Module),
    ("PROPERTY GRAPH ", Space::Graph),
    ("EMBEDDING MODEL ", Space::Model),
    ("XML SCHEMA ", Space::XmlSchema),
    ("XQUERY MODULE ", Space::XQueryModule),
    ("TYPE ", Space::Type),
];

/// The space of the object a grant `on` it names, none for future objects.
fn space_on(on: &str) -> Option<Space> {
    OBJECT_WORDS.iter().find(|(word, _)| on.starts_with(word)).map(|(_, space)| *space)
}

/// The word GRANT names an object of `space` by, if it grants on one.
fn word_of(space: Space) -> Option<&'static str> {
    OBJECT_WORDS.iter().find(|(_, s)| *s == space).map(|(word, _)| *word)
}

/// Adds to each of `items` run by another than the owner the user or
/// role it runs as, and the grants to it, or to PUBLIC, on each object it
/// needs, so it comes after them, as a view of another's table needs
/// SELECT on it.
pub(super) fn privileges_needed(items: &mut [Item]) {
    for item in items.iter_mut() {
        let (who, space) = match &item.acting {
            Acting::Owner => continue,
            Acting::User(who) => (who.clone(), Space::User),
            Acting::Role(who) => (who.clone(), Space::Role),
        };
        // Whom it runs as is made before it.
        let mut granted: Vec<(Space, QualifiedName)> = vec![(space, global(&who))];
        for (space, name) in &item.needs {
            let Some(word) = word_of(*space) else { continue };
            let on = format!("{word}{}", qualified(name));
            granted.push((Space::Other, grants_to(&on, &who)));
            granted.push((Space::Other, grants_to(&on, PUBLIC)));
        }
        item.needs.extend(granted);
    }
}

/// The grantee of a grant to every user.
const PUBLIC: &str = "PUBLIC";

/// The GRANT of `g`, of the object `object`, run as its grantor.
fn granted(cx: &Cx<'_>, object: &QualifiedName, g: &Grant<'_>) -> Item {
    let grantee = g.grantee.map_or_else(|| PUBLIC.to_owned(), ident);
    let mut sql = format!("GRANT {} ON {} TO {grantee}", g.privileges, g.on);
    if g.hierarchy {
        sql.push_str(" WITH HIERARCHY OPTION");
    }
    if g.grantable {
        sql.push_str(" WITH GRANT OPTION");
    }
    let acting = cx.acting_as(g.grantor);
    if matches!(acting, Acting::Role(_)) {
        sql.push_str(" GRANTED BY CURRENT_ROLE");
    }
    let mut item = match space_on(&g.on) {
        Some(space) => Item::new(Phase::Before, GRANT, sql).of(object).needing(space, object),
        None => Item::new(Phase::After, GRANT, sql).of(object),
    };
    if let Some(to) = g.grantee {
        item = item.needing(space_of(cx, to), &global(to));
    }
    item.defines.push((Space::Other, grants_to(&g.on, g.grantee.unwrap_or(PUBLIC))));
    let by = (space_of(cx, g.grantor), global(g.grantor));
    item.needing(Space::Other, &grants_to(&g.on, g.grantor)).needing_all([by]).acted_by(acting)
}

/// Adds the grants on each table and view of a schema scripted.
///
/// # Errors
///
/// SQLCODE -900 if one is of SELECT on a table/method pair, which the
/// script does not write (`refused_method`).
fn tables(cx: &Cx<'_>, script: &mut Script) -> Result<()> {
    let catalog = &cx.st.catalog;
    let tables = catalog.tables().into_iter().map(|t| (&t.name, &t.columns));
    let relations: Vec<_> = tables.chain(catalog.views().into_iter().map(|v| (&v.name, &v.columns))).collect();
    for (name, columns) in relations.into_iter().filter(|(n, _)| cx.holds(&n.auth)) {
        for p in catalog.privileges(name).into_iter().filter(|p| p.grantor != SYSTEM_GRANTOR) {
            refused_method(name, &p.actions)?;
            let on = format!("TABLE {}", qualified(name));
            let one = |privileges: String, hierarchy: bool| Grant {
                on: on.clone(),
                privileges,
                grantor: &p.grantor,
                grantee: p.grantee.as_deref(),
                grantable: p.grantable,
                hierarchy,
            };
            let listed = actions(&p.actions, columns);
            if !listed.is_empty() {
                script.push(granted(cx, name, &one(listed, false)));
            }
            if p.actions.typed.hierarchy {
                script.push(granted(cx, name, &one("SELECT".to_owned(), true)));
            }
        }
    }
    Ok(())
}

/// Refuses a grant of SELECT on a table/method pair of `table`
/// [ISO/IEC 9075-2:2023 §12.3]. GRANT names the method by its name and
/// parameter types, and the catalog keeps the specific name alone, so the
/// script cannot write it back, and it is refused rather than left out.
///
/// # Errors
///
/// SQLCODE -900 if `actions` hold one.
fn refused_method(table: &QualifiedName, actions: &Actions) -> Result<()> {
    let Some(method) = actions.typed.methods.first() else { return Ok(()) };
    let msg = format!(
        "[EXTENSION] SCRIPT DATABASE writes no grant of SELECT on the table/method pair of {table} and {method}, \
         which GRANT names by the method's name and types"
    );
    Err(SqlError::new(Code::Unsupported, msg))
}

/// The `<privileges>` of `actions` on a table of `columns`, but the
/// hierarchy option, each of columns with its column list unless it is on
/// every column. The privilege of SELECT on a table/method pair is not
/// written.
fn actions(actions: &Actions, columns: &[ColumnDesc]) -> String {
    let mut out: Vec<String> = Vec::new();
    if actions.select {
        out.push("SELECT".to_owned());
    }
    for (word, held) in [("INSERT", &actions.insert), ("UPDATE", &actions.update), ("REFERENCES", &actions.references)] {
        if held.is_empty() {
            continue;
        }
        if held.len() == columns.len() {
            out.push(word.to_owned());
            continue;
        }
        let names: Vec<String> = held.iter().filter_map(|p| columns.get(*p)).map(|c| ident(&c.name)).collect();
        out.push(format!("{word} ({})", names.join(", ")));
    }
    for (word, held) in [("DELETE", actions.delete), ("TRIGGER", actions.trigger)] {
        if held {
            out.push(word.to_owned());
        }
    }
    out.join(", ")
}

/// Adds the grants on the future objects of schemas (RULES.md D3030,
/// D3250). One of a schema is written when the schema is, and one of
/// every schema or of those an identifier owns when the database is
/// written whole.
fn future(cx: &Cx<'_>, script: &mut Script) {
    for f in cx.st.catalog.future_grants() {
        let Some((scope, object)) = scope_of(cx, &f.scope) else { continue };
        let kind = match f.kind {
            SchemaObjects::Tables => "TABLES",
            SchemaObjects::Views => "VIEWS",
            SchemaObjects::Sequences => "SEQUENCES",
        };
        let on = format!("FUTURE {kind} IN {scope}");
        let g = Grant {
            on,
            privileges: f.action.name().to_owned(),
            grantor: &f.grantor,
            grantee: f.grantee.as_deref(),
            grantable: f.grantable,
            hierarchy: false,
        };
        script.push(granted(cx, &object, &g));
    }
}

/// The `<schema scope>` `scope` as GRANT writes it, and the name of the
/// object its rows are of, or none if it is not scripted.
fn scope_of(cx: &Cx<'_>, scope: &SchemaScope) -> Option<(String, QualifiedName)> {
    match scope {
        SchemaScope::Schema(s) => cx.holds(s).then(|| (format!("SCHEMA {}", ident(s)), QualifiedName::of_schema(s))),
        SchemaScope::All => cx.whole().then(|| ("ALL SCHEMAS".to_owned(), global(""))),
        SchemaScope::OwnedBy(who) => cx.whole().then(|| (format!("SCHEMAS OWNED BY {}", ident(who)), global(""))),
    }
}
