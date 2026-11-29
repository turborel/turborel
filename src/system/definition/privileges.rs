//! [ISO/IEC 9075:1992 §21.3.3, §21.3.20-§21.3.22] The Definition Schema's
//! tables of users and privileges: USERS, TABLE_PRIVILEGES,
//! COLUMN_PRIVILEGES and USAGE_PRIVILEGES.
//!
//! The privilege descriptors are those of the owners, of the grantor
//! "_SYSTEM" [§4.26]: every privilege on a base table and on each of its
//! columns, grantable [§11.3 GR4]; on a view, those its owner holds
//! [X3.135-1986 §6.6 SR3b i]; those of each `<grant statement>`; and on the
//! Information Schema, SELECT to PUBLIC, WITH GRANT OPTION, of the grantor
//! INFORMATION_SCHEMA \[§21.1\]. A table privilege but DELETE is also one on
//! each column [§11.3 GR4, §11.36 GR3]; INSERT, UPDATE or REFERENCES on
//! every column is the table privilege too, there being no other record of
//! one.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::{CHARACTER_SET, Columns, Object, defined, ids, objects, schemas, sql_text, usage};
use crate::catalog::{Actions, ColumnDesc, QualifiedName, applicable, owner_of, sole};
use crate::error::Result;
use crate::storage::Row;
use crate::system::{Rows, SYSTEM_GRANTOR, Seen, SystemTable, catalog_name, text, yes};

/// [§21.3.20 Description 2] The grantee of a privilege granted to all.
pub(super) const PUBLIC: &str = "PUBLIC";

/// [ISO/IEC 9075-2:2023 §12.2] The kind of a descriptor that tells a
/// SELECT has WITH HIERARCHY OPTION: no row of its own, but the
/// WITH_HIERARCHY of its SELECT's.
const HIERARCHY: &str = "SELECT WITH HIERARCHY OPTION";

/// The tables.
pub(super) fn tables() -> Vec<Arc<dyn SystemTable>> {
    vec![
        defined("USERS", users_columns, Rows::Fallible(users)),
        defined("TABLE_PRIVILEGES", table_privileges_columns, Rows::Fallible(table_privileges)),
        defined("COLUMN_PRIVILEGES", column_privileges_columns, Rows::Fallible(column_privileges)),
        defined("USAGE_PRIVILEGES", usage_privileges_columns, Rows::Fallible(usage_privileges)),
    ]
}

/// A privilege descriptor: its grantor, grantee, table, privilege, and
/// column if it is a column privilege's.
pub(super) type Descriptor = (String, String, QualifiedName, &'static str, Option<String>);

/// Every privilege descriptor, each once, and whether it is grantable.
///
/// # Errors
///
/// A view of the Information Schema does not bind: a defect.
pub(super) fn descriptors(seen: &Seen<'_>) -> Result<BTreeMap<Descriptor, bool>> {
    let catalog = &*seen.state.catalog;
    let mut all = BTreeMap::new();
    for o in objects(seen)? {
        let owned = catalog.table(&o.name).is_some() || catalog.view(&o.name).is_some();
        if !owned {
            let select = Actions { select: true, ..Actions::default() };
            add(&mut all, (SYSTEM_GRANTOR, &o.name.auth, &o), (&select, &select));
            add(&mut all, (&o.name.auth, PUBLIC, &o), (&select, &select));
            continue;
        }
        let schema_owner = owner_of(catalog, &o.name.auth);
        let (held, grantable) = applicable(catalog, sole(catalog, schema_owner), &o.name);
        add(&mut all, (SYSTEM_GRANTOR, schema_owner, &o), (&held, &grantable));
        // One grantor's privileges to one grantee taken together: UPDATE
        // on every column, on some grantable, is UPDATE on the table.
        let mut pairs: BTreeMap<(&str, &str), (Actions, Actions)> = BTreeMap::new();
        for p in catalog.privileges(&o.name) {
            let (pair_held, pair_given) = pairs.entry((&p.grantor, p.grantee.as_deref().unwrap_or(PUBLIC))).or_default();
            pair_held.add(&p.actions);
            if p.grantable {
                pair_given.add(&p.actions);
            }
        }
        for ((grantor, grantee), (pair_held, pair_given)) in &pairs {
            add(&mut all, (grantor, grantee, &o), (pair_held, pair_given));
        }
    }
    Ok(all)
}

/// Adds to `all` the descriptors of `held` on `object`, granted by
/// `grantor` to `grantee`, grantable as `grantable` says.
fn add(all: &mut BTreeMap<Descriptor, bool>, (grantor, grantee, object): (&str, &str, &Object), (held, grantable): (&Actions, &Actions)) {
    let width = object.columns.len();
    let every = |columns: &BTreeSet<usize>| width > 0 && (0..width).all(|c| columns.contains(&c));
    let table = [
        ("SELECT", held.select, grantable.select),
        ("INSERT", every(&held.insert), every(&grantable.insert)),
        ("DELETE", held.delete, grantable.delete),
        ("UPDATE", every(&held.update), every(&grantable.update)),
        ("REFERENCES", every(&held.references), every(&grantable.references)),
        ("TRIGGER", held.trigger, grantable.trigger),
        (HIERARCHY, held.typed.hierarchy, grantable.typed.hierarchy),
    ];
    let mut put = |kind: &'static str, column: Option<String>, can: bool| {
        let key = (grantor.to_owned(), grantee.to_owned(), object.name.clone(), kind, column);
        let was = all.get(&key).copied().unwrap_or(false);
        all.insert(key, was || can);
    };
    for (kind, _, can) in table.into_iter().filter(|t| t.1) {
        put(kind, None, can);
    }
    for (at, c) in object.columns.iter().enumerate() {
        let columns = [
            ("SELECT", held.select, grantable.select),
            ("INSERT", held.insert.contains(&at), grantable.insert.contains(&at)),
            ("UPDATE", held.update.contains(&at), grantable.update.contains(&at)),
            ("REFERENCES", held.references.contains(&at), grantable.references.contains(&at)),
        ];
        for (kind, _, can) in columns.into_iter().filter(|t| t.1) {
            put(kind, Some(c.name.clone()), can);
        }
    }
}

// ---------------------------------------------------------------------------
// [§21.3.3] USERS
// ---------------------------------------------------------------------------

fn users_columns() -> Vec<ColumnDesc> {
    Columns::of().id("USER_NAME", true).done()
}

/// Every `<authorization identifier>` known: of each schema's owner, and
/// each grantor and grantee, "_SYSTEM" and PUBLIC among them, and each
/// role [ISO/IEC 9075-2:2023 §4.42.3], in order.
fn users(seen: &Seen<'_>) -> Result<Vec<Row>> {
    let mut known: BTreeSet<String> = schemas(seen).into_iter().collect();
    known.extend([SYSTEM_GRANTOR.to_owned(), PUBLIC.to_owned()]);
    for (grantor, grantee, ..) in descriptors(seen)?.into_keys() {
        known.extend([grantor, grantee]);
    }
    let roles = seen.state.catalog.roles();
    known.extend(roles.names.iter().cloned());
    for a in &roles.authorizations {
        known.extend([a.grantor.clone(), a.grantee.clone().unwrap_or_else(|| PUBLIC.to_owned())]);
    }
    Ok(known.iter().map(|u| vec![text(u)]).collect())
}

// ---------------------------------------------------------------------------
// [§21.3.20] TABLE_PRIVILEGES, [§21.3.21] COLUMN_PRIVILEGES
// ---------------------------------------------------------------------------

fn table_privileges_columns() -> Vec<ColumnDesc> {
    let columns = Columns::of().id("GRANTOR", true).id("GRANTEE", true).ids("TABLE", true).data("PRIVILEGE_TYPE", true);
    columns.data("IS_GRANTABLE", true).data("WITH_HIERARCHY", true).done()
}

/// Each table privilege descriptor, a SELECT's WITH_HIERARCHY YES if it
/// has WITH HIERARCHY OPTION [ISO/IEC 9075-2:2023 §12.2].
fn table_privileges(seen: &Seen<'_>) -> Result<Vec<Row>> {
    let catalog = catalog_name(seen);
    let all = descriptors(seen)?;
    let hierarchy: BTreeSet<(&String, &String, &QualifiedName)> =
        all.keys().filter(|(.., kind, column)| *kind == HIERARCHY && column.is_none()).map(|(g, e, t, ..)| (g, e, t)).collect();
    Ok(all
        .iter()
        .filter(|((.., kind, column), _)| column.is_none() && *kind != HIERARCHY)
        .map(|((grantor, grantee, table, kind, _), grantable)| {
            let with = *kind == "SELECT" && hierarchy.contains(&(grantor, grantee, table));
            [vec![text(grantor), text(grantee)], ids(&catalog, table).to_vec(), vec![text(kind), yes(*grantable), yes(with)]].concat()
        })
        .collect())
}

fn column_privileges_columns() -> Vec<ColumnDesc> {
    Columns::of()
        .id("GRANTOR", true)
        .id("GRANTEE", true)
        .ids("TABLE", true)
        .id("COLUMN_NAME", true)
        .data("PRIVILEGE_TYPE", true)
        .data("IS_GRANTABLE", true)
        .done()
}

/// Each column privilege descriptor.
fn column_privileges(seen: &Seen<'_>) -> Result<Vec<Row>> {
    let catalog = catalog_name(seen);
    Ok(descriptors(seen)?
        .into_iter()
        .filter_map(|((grantor, grantee, table, kind, column), grantable)| {
            let column = text(&column?);
            Some([vec![text(&grantor), text(&grantee)], ids(&catalog, &table).to_vec(), vec![column, text(kind), yes(grantable)]].concat())
        })
        .collect())
}

// ---------------------------------------------------------------------------
// [§21.3.22] USAGE_PRIVILEGES
// ---------------------------------------------------------------------------

fn usage_privileges_columns() -> Vec<ColumnDesc> {
    Columns::of().id("GRANTOR", true).id("GRANTEE", true).ids("OBJECT", true).id("OBJECT_TYPE", true).data("IS_GRANTABLE", true).done()
}

/// USAGE on the character set and collation SQL_TEXT (`definition::usage`),
/// and each grant on the character set;
/// on each domain, its owner's, grantable as [§11.21 GR4] says
/// (`State::owner_grantable`), and each granted; on each collation, its
/// owner's [ISO/IEC 9075-2:2023 §11.43 GR2], and each granted; and on each
/// sequence generator, its owner's, grantable [§11.72 GR2], and each
/// granted; and on each registered XML Schema
/// (`definition/xml_schemas.rs`) and registered XQuery module.
///
/// # Errors
///
/// A domain constraint's condition no longer binds.
fn usage_privileges(seen: &Seen<'_>) -> Result<Vec<Row>> {
    let catalog = catalog_name(seen);
    let mut rows: Vec<Row> = usage()
        .into_iter()
        .map(|(kind, grantable)| {
            [vec![text(SYSTEM_GRANTOR), text(PUBLIC)], ids(&catalog, &sql_text()).to_vec(), vec![text(kind), yes(grantable)]].concat()
        })
        .collect();
    let object = |(name, kind): (&QualifiedName, &str), grantor: &str, grantee: &str, grantable: bool| {
        [vec![text(grantor), text(grantee)], ids(&catalog, name).to_vec(), vec![text(kind), yes(grantable)]].concat()
    };
    // [ISO/IEC 9075-2:2023 §12.2 GR3] Each grant of USAGE on SQL_TEXT made
    // (RULES.md D1445).
    let granted = seen.state.catalog.character_set_usage().iter();
    let charset = sql_text();
    rows.extend(granted.map(|u| object((&charset, CHARACTER_SET), &u.grantor, u.grantee.as_deref().unwrap_or(PUBLIC), u.grantable)));
    let collation =
        |name: &QualifiedName, grantor: &str, grantee: &str, grantable: bool| object((name, "COLLATION"), grantor, grantee, grantable);
    // The built-ins, as SQL_TEXT, PUBLIC's.
    for name in seen.state.collations.keys().filter(|n| **n != sql_text().ident) {
        let built = QualifiedName { auth: sql_text().auth, ident: name.clone() };
        rows.push(collation(&built, SYSTEM_GRANTOR, PUBLIC, false));
    }
    for c in seen.state.catalog.collations() {
        rows.push(collation(&c.name, SYSTEM_GRANTOR, owner_of(&*seen.state.catalog, &c.name.auth), true));
        rows.extend(c.usage.iter().map(|u| collation(&c.name, &u.grantor, u.grantee.as_deref().unwrap_or(PUBLIC), u.grantable)));
    }
    for s in seen.state.catalog.sequences() {
        let named = (&s.name, "SEQUENCE");
        rows.push(object(named, SYSTEM_GRANTOR, owner_of(&*seen.state.catalog, &s.name.auth), true));
        rows.extend(s.usage.iter().map(|u| object(named, &u.grantor, u.grantee.as_deref().unwrap_or(PUBLIC), u.grantable)));
    }
    for d in seen.state.catalog.domains() {
        let row = |grantor: &str, grantee: &str, grantable: bool| {
            [vec![text(grantor), text(grantee)], ids(&catalog, &d.name).to_vec(), vec![text("DOMAIN"), yes(grantable)]].concat()
        };
        rows.push(row(SYSTEM_GRANTOR, owner_of(&*seen.state.catalog, &d.name.auth), seen.state.owner_grantable(d)?));
        rows.extend(d.usage.iter().map(|u| row(&u.grantor, u.grantee.as_deref().unwrap_or(PUBLIC), u.grantable)));
    }
    rows.extend(super::xml_schemas::usage(seen));
    rows.extend(xquery_module_usage(seen));
    Ok(rows)
}

/// \[EXTENSION\] The OBJECT_TYPE of USAGE on a registered XQuery module
/// (RULES.md D106), the words that name one in GRANT.
const XQUERY_MODULE_OBJECT: &str = "XQUERY MODULE";

/// \[EXTENSION\] The rows of USAGE_PRIVILEGES of registered XQuery
/// modules: on each, its schema's owner's, of "_SYSTEM", grantable, and
/// each granted, as of a registered XML Schema.
fn xquery_module_usage(seen: &Seen<'_>) -> Vec<Row> {
    let catalog = catalog_name(seen);
    let row = |name: &QualifiedName, (grantor, grantee): (&str, &str), grantable: bool| -> Row {
        [vec![text(grantor), text(grantee)], ids(&catalog, name).to_vec(), vec![text(XQUERY_MODULE_OBJECT), yes(grantable)]].concat()
    };
    let mut rows = Vec::new();
    for m in seen.state.catalog.xquery_modules() {
        rows.push(row(&m.name, (SYSTEM_GRANTOR, owner_of(&*seen.state.catalog, &m.name.auth)), true));
        rows.extend(m.usage.iter().map(|u| row(&m.name, (&u.grantor, u.grantee.as_deref().unwrap_or(PUBLIC)), u.grantable)));
    }
    rows
}
