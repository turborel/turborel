//! \[EXTENSION\] The statements of a script of the family types (RULES.md
//! D4160, D4172). It writes a CREATE COLLATION of each collation made from
//! a built-in one, a CREATE DOMAIN of each domain, a CREATE TYPE of each
//! user-defined type, distinct or structured, with its method
//! specifications, a CREATE CAST, CREATE ORDERING and CREATE TRANSFORM of
//! each user-defined cast, ordering and transform, and a CREATE SEQUENCE
//! of each sequence generator, which goes on from the next value it would
//! give (D4173). The character set SQL_TEXT, its built-in collations and
//! the translations are the system's, none made by a statement, so the
//! script writes nothing of them.

use super::{Cx, Item, Phase, Script, Space, qualified, schema_object};
use crate::ast::UserFunction;
use crate::catalog::{ColumnDefault, ConstraintAttributes, ConstraintKind, DomainDesc, QualifiedName, types_in};
use crate::error::{Code, Result, SqlError};
use crate::value::DataType;
use crate::value::collation::Pad;
use crate::value::datetime::Moment;

mod links;
mod sequences;
mod udts;

/// Adds the statements of the family to `script`.
///
/// # Errors
///
/// A default of a domain, a large object, cannot be read, or the counters
/// of the sequence generators cannot be.
pub(super) fn add(cx: &Cx<'_>, script: &mut Script) -> Result<()> {
    collations(cx, script);
    for domain in cx.st.catalog.domains() {
        if cx.holds(&domain.name.auth) {
            script.push(domain_item(cx, domain)?);
        }
    }
    udts::add(cx, script);
    links::add(cx, script);
    sequences::add(cx, script)
}

/// Adds the CREATE COLLATION of each collation of a schema scripted. Its
/// base is a built-in collation, so it needs none of the script's.
fn collations(cx: &Cx<'_>, script: &mut Script) {
    for c in cx.st.catalog.collations() {
        if !cx.holds(&c.name.auth) {
            continue;
        }
        let pad = match c.pad {
            Pad::Space => "PAD SPACE",
            Pad::None => "NO PAD",
        };
        let sql = format!("CREATE COLLATION {} FOR SQL_TEXT FROM INFORMATION_SCHEMA.{} {pad}", qualified(&c.name), super::ident(&c.base));
        let item = Item::new(Phase::Before, "COLLATION", sql).of(&c.name).defining(Space::Collation, &c.name);
        script.push(in_schema(cx, item, &c.name));
    }
}

/// `item`, of the object `name`, made by its schema's owner once its
/// schema is.
fn in_schema(cx: &Cx<'_>, item: Item, name: &QualifiedName) -> Item {
    item.needing(Space::Schema, &schema_object(&name.auth)).acted_by(cx.acting(&name.auth))
}

/// The CREATE DOMAIN of `d`, with its collation, default and each of its
/// constraints by name, deferrable and initially deferred as it is.
///
/// # Errors
///
/// Its default, a large object, cannot be read. SQLCODE -900 for a
/// constraint of it that is no CHECK, which no domain definition makes.
fn domain_item(cx: &Cx<'_>, d: &DomainDesc) -> Result<Item> {
    let mut sql = format!("CREATE DOMAIN {} AS {}", qualified(&d.name), d.data_type);
    let mut needs = type_needs(&d.data_type, None);
    if let Some(c) = &d.collation {
        sql.push_str(" COLLATE ");
        sql.push_str(&qualified(c));
        needs.extend(collation_need(cx, c));
    }
    if let Some(default) = &d.default {
        sql.push_str(" DEFAULT ");
        sql.push_str(&default_sql(default, &d.data_type)?);
    }
    let mut item = Item::new(Phase::Before, "DOMAIN", String::new());
    for c in &d.constraints {
        let ConstraintKind::Check { text, reads, names, .. } = &c.kind else {
            let msg = format!("[EXTENSION] SCRIPT DATABASE cannot write constraint {} of domain {}, as it is no CHECK", c.name, d.name);
            return Err(SqlError::new(Code::Unsupported, msg));
        };
        sql.push_str(" CONSTRAINT ");
        sql.push_str(&qualified(&c.name));
        sql.push_str(" CHECK (");
        sql.push_str(text);
        sql.push(')');
        sql.push_str(deferral(c.attributes));
        needs.extend(reads.iter().map(|r| (Space::Relation, r.clone())));
        item = item.naming(names);
    }
    item.sql = sql;
    let item = item.of(&d.name).defining(Space::Domain, &d.name).needing_all(needs);
    Ok(in_schema(cx, item, &d.name))
}

/// The `<constraint attributes>` of `a`, none of a constraint not
/// deferrable, which is initially immediate.
fn deferral(a: ConstraintAttributes) -> &'static str {
    match (a.deferrable, a.initially_deferred) {
        (true, true) => " DEFERRABLE INITIALLY DEFERRED",
        (true, false) => " DEFERRABLE",
        (false, true) => " INITIALLY DEFERRED",
        (false, false) => "",
    }
}

/// The need of the collation `c`, if it is one the script makes rather
/// than a built-in one.
fn collation_need(cx: &Cx<'_>, c: &QualifiedName) -> Option<(Space, QualifiedName)> {
    cx.st.catalog.collation(c).map(|_| (Space::Collation, c.clone()))
}

/// The user-defined types `t` is based on, each a need, but `own`, the
/// type being defined.
fn type_needs(t: &DataType, own: Option<&QualifiedName>) -> Vec<(Space, QualifiedName)> {
    let mut named = Vec::new();
    types_in(t, &mut named);
    named.into_iter().filter(|n| Some(n) != own).map(|n| (Space::Type, n)).collect()
}

/// `default` written as a `<default option>` of a site of type `t`.
///
/// # Errors
///
/// Its value, a large object, cannot be read.
fn default_sql(default: &ColumnDefault, t: &DataType) -> Result<String> {
    Ok(match default {
        ColumnDefault::Value(v) => super::rows::value_literal(v, t, &super::rows::Shapes::default())?,
        ColumnDefault::User(f) => match f {
            UserFunction::Current => "CURRENT_USER",
            UserFunction::Session => "SESSION_USER",
            UserFunction::System => "SYSTEM_USER",
            UserFunction::Role => "CURRENT_ROLE",
        }
        .to_owned(),
        ColumnDefault::Datetime(moment, precision, local) => match (moment, local) {
            (Moment::Date, _) => "CURRENT_DATE".to_owned(),
            (Moment::Time, false) => format!("CURRENT_TIME({precision})"),
            (Moment::Timestamp, false) => format!("CURRENT_TIMESTAMP({precision})"),
            (Moment::Time, true) => format!("LOCALTIME({precision})"),
            (Moment::Timestamp, true) => format!("LOCALTIMESTAMP({precision})"),
        },
    })
}
