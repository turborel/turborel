//! \[DESIGN\] The catalog's descriptions in bytes (RULES.md D25). A
//! checkpoint's image records the definitions as they are, so a database
//! opens from them, not from every definition ever made (`db/snapshot.rs`).
//! Fields are written through `bytes.rs`, values as in `value/codec.rs`.
//!
//! ```text
//! name:       auth (str), ident (str)
//! positions:  count u32, each u32
//! type:       a tag u8 of its kind, then its parameters (value/types/tags.rs)
//! default:    0 none | 1 value | 2 a user value function u8 (0
//!             CURRENT_USER, 1 SESSION_USER, 2 SYSTEM_USER, 3 CURRENT_ROLE)
//!             | 3 a datetime value function u8 (0 CURRENT_DATE, 1
//!             CURRENT_TIME, 2 CURRENT_TIMESTAMP, 3 LOCALTIME, 4
//!             LOCALTIMESTAMP), precision u32
//! column:     name (str), type, not null u8, default, domain (0, or 1, a
//!             name and its default), collation (0, or 1 and a name),
//!             generated (catalog/codec/columns.rs)
//! table:      name, columns (count u32, each a column), constraints (count
//!             u32, each a constraint), engine (str), options (count u32,
//!             each str and value), generation u32, temporary u8 (0
//!             persistent; 1 global, 2 created local or 3 declared, then
//!             on commit delete rows u8), typed (catalog/codec/structured.rs),
//!             periods (count u32, each name (str), start (str), end (str)
//!             and its constraint (count u32 of at most one name))
//! constraint: name, kind, deferrable u8, initially deferred u8, domain (0,
//!             or 1 and the name of the domain it is a copy of)
//! kind:       0 not null, position u32 | 1 unique, positions, primary u8,
//!             nulls distinct u8, period (0, or 1 and str) | 2 foreign key
//!             (catalog/codec/foreign.rs) | 3 check, text (str), names
//!             (str), reads (count u32, names), horizon | 4 connection
//!             (catalog/codec/graphs.rs)
//! horizon:    widths (count u32, each a name and its degree u32), routines
//!             (0 not fixed, or 1, count u32 and names), XML Schemas (count
//!             u32, names), XQuery modules (count u32, names), static
//!             typing u8
//! domain:     name, type, default, constraints (count u32, each a
//!             constraint), usage (count u32, each grantor (str), grantee
//!             (0 PUBLIC, or 1 and str), grantable u8), collation (0, or 1
//!             and a name)
//! view:       name, columns, query (str), names (str), check option u8 (0
//!             none, 1 cascaded, 2 local), grouped u8, updates (0, or 1, a
//!             name and positions), reads (count u32, names), horizon,
//!             underlying (0, or 1, leaves (count u32, names), and for each
//!             column (count u32) the columns it is drawn from (count u32,
//!             each a name and str)), typed
//! privilege:  grantor (str), grantee (0 PUBLIC, or 1 and str), table name,
//!             select u8, delete u8, insert positions, update positions,
//!             references positions, trigger u8, hierarchy u8, methods
//!             (count u32, names), grantable u8
//! ```
//!
//! The other descriptions are laid out in the submodules. Collations,
//! sequence generators, user-defined types, XML Schemas and XQuery modules
//! are in `objects.rs`, indexes in `indexes.rs`, and triggers in
//! `triggers.rs`. SQL-invoked routines and SQL-server modules are in
//! `routines.rs`, and structured types, casts, orderings and transforms in
//! `structured.rs`. Property graphs are in `graphs.rs`, graph types and GQL
//! graphs in `graph_types.rs`, and roles in `roles.rs`. Spatial reference
//! systems and geometry columns are in `spatial.rs`, and partitioning in
//! `partitions.rs`.

use std::collections::BTreeSet;

use super::{
    Actions, CheckLevels, ConstraintAttributes, ConstraintDesc, ConstraintKind, DomainDesc, Horizon, MatchType, PeriodDesc, PrivilegeDesc,
    QualifiedName, ReferentialAction, TableDesc, Temporary, TemporaryKind, TypedActions, Underlying, UsageDesc, ViewDesc,
};
use crate::bytes::{Put, Reader};
use crate::error::Result;
use crate::value::codec::{put_value, value};

mod columns;
mod foreign;
mod graph_types;
mod graphs;
mod indexes;
mod objects;
mod partitions;
mod roles;
mod routines;
mod spatial;
mod structured;
mod triggers;
use crate::value::types::tags::{data_type, put_type};
use columns::{column, put_column};
pub(crate) use columns::{default, put_default};
pub(crate) use graph_types::{gql_graph, graph_type, put_gql_graph, put_graph_type};
pub(crate) use graphs::{graph, put_graph};
pub(crate) use indexes::{index, put_index};
pub(crate) use objects::{
    collation, put_collation, put_sequence, put_user_type, put_xml_schema, put_xquery_module, sequence, user_type, xml_schema,
    xquery_module,
};
pub(crate) use partitions::{partitioning, put_partitioning};
pub(crate) use roles::{put_roles, roles};
pub(crate) use routines::{module, put_module, put_routine, routine};
pub(crate) use spatial::{put_spatial, put_spatial_change, spatial, spatial_change};
pub(crate) use structured::{cast, ordering, put_cast, put_ordering, put_structured_type, put_transforms, structured_type, transforms};
pub(crate) use triggers::{put_trigger, trigger};

/// A count, or a position, as a u32 (`bytes::count_of`). The catalog's
/// own lists are checked before an image is encoded (`Snapshot::sized`).
/// A descriptor's lists, and the positions within them, are bound by the
/// descriptors a catalog can hold in memory, far short of `u32::MAX`, so
/// none is cut.
fn count(n: usize) -> u32 {
    crate::bytes::count_of(n)
}

/// A u32 read as a position.
fn position(r: &mut Reader<'_>) -> Result<usize> {
    Ok(usize::try_from(r.u32()?).unwrap_or(usize::MAX))
}

/// Items written by `put`, after how many.
fn put_all<T>(out: &mut Vec<u8>, items: impl ExactSizeIterator<Item = T>, mut put: impl FnMut(&mut Vec<u8>, T)) {
    out.put_u32(count(items.len()));
    for item in items {
        put(out, item);
    }
}

/// Items read by `get`, after how many.
fn get_all<T>(r: &mut Reader<'_>, mut get: impl FnMut(&mut Reader<'_>) -> Result<T>) -> Result<Vec<T>> {
    (0..r.u32()?).map(|_| get(r)).collect()
}

pub(crate) fn put_name(out: &mut Vec<u8>, name: &QualifiedName) {
    out.put_str(&name.auth);
    out.put_str(&name.ident);
}

pub(crate) fn qualified(r: &mut Reader<'_>) -> Result<QualifiedName> {
    Ok(QualifiedName { auth: r.str()?, ident: r.str()? })
}

/// A string, as `put_str` writes it.
fn text(r: &mut Reader<'_>) -> Result<String> {
    r.str()
}

/// A name that may be none, 0 or 1 then the name.
fn put_some_name(out: &mut Vec<u8>, name: Option<&QualifiedName>) {
    put_flag(out, name.is_some());
    if let Some(name) = name {
        put_name(out, name);
    }
}

/// The name `put_some_name` wrote, if one.
fn some_name(r: &mut Reader<'_>) -> Result<Option<QualifiedName>> {
    if flag(r)? { qualified(r).map(Some) } else { Ok(None) }
}

/// A string that may be absent, 0 or 1 and the string.
pub(super) fn put_optional(out: &mut Vec<u8>, text: Option<&str>) {
    put_flag(out, text.is_some());
    if let Some(text) = text {
        out.put_str(text);
    }
}

/// The string `put_optional` wrote, if any.
pub(super) fn optional(r: &mut Reader<'_>) -> Result<Option<String>> {
    if flag(r)? { r.str().map(Some) } else { Ok(None) }
}

fn put_positions<'a>(out: &mut Vec<u8>, positions: impl ExactSizeIterator<Item = &'a usize>) {
    put_all(out, positions, |out, &p| out.put_u32(count(p)));
}

fn positions(r: &mut Reader<'_>) -> Result<Vec<usize>> {
    get_all(r, position)
}

/// A flag, 0 or 1.
pub(super) fn put_flag(out: &mut Vec<u8>, flag: bool) {
    out.put_u8(u8::from(flag));
}

/// The flag `put_flag` wrote. Any byte but 0 or 1 is corrupt.
pub(super) fn flag(r: &mut Reader<'_>) -> Result<bool> {
    match r.u8()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(r.corrupt("a flag is neither 0 nor 1")),
    }
}

/// A horizon in bytes. It holds each table's columns seen, its subject
/// routines if fixed, its XML Schemas, its XQuery modules, and whether its
/// XQuery expressions are typed statically.
pub(super) fn put_horizon(out: &mut Vec<u8>, horizon: &Horizon) {
    put_all(out, horizon.widths.iter(), |out, (table, degree)| {
        put_name(out, table);
        out.put_u32(count(*degree));
    });
    put_flag(out, horizon.routines.is_some());
    if let Some(routines) = &horizon.routines {
        put_all(out, routines.iter(), put_name);
    }
    put_all(out, horizon.xml_schemas.iter(), put_name);
    put_all(out, horizon.xquery_modules.iter(), put_name);
    put_flag(out, horizon.static_typing);
}

/// What `put_horizon` wrote.
pub(super) fn horizon(r: &mut Reader<'_>) -> Result<Horizon> {
    let widths = get_all(r, |r| Ok((qualified(r)?, position(r)?)))?;
    let routines = if flag(r)? { Some(get_all(r, qualified)?) } else { None };
    let xml_schemas = get_all(r, qualified)?;
    let xquery_modules = get_all(r, qualified)?;
    Ok(Horizon { widths, routines, xml_schemas, xquery_modules, static_typing: flag(r)? })
}

/// The referential actions, each at the place of its tag.
const ACTIONS: [ReferentialAction; 5] = [
    ReferentialAction::Cascade,
    ReferentialAction::SetNull,
    ReferentialAction::SetDefault,
    ReferentialAction::NoAction,
    ReferentialAction::Restrict,
];
/// The match types, each at the place of its tag.
const MATCHES: [MatchType; 3] = [MatchType::Simple, MatchType::Partial, MatchType::Full];

/// The tag of `item`, its place in `all`.
fn tag_of<T: PartialEq>(all: &[T], item: &T) -> u8 {
    u8::try_from(all.iter().position(|a| a == item).unwrap_or_default()).unwrap_or_default()
}

/// The item of `tag` in `all`.
fn of_tag<T: Copy>(r: &Reader<'_>, all: &[T], tag: u8) -> Result<T> {
    all.get(usize::from(tag)).copied().ok_or_else(|| r.corrupt("not a known tag"))
}

fn put_kind(out: &mut Vec<u8>, kind: &ConstraintKind) {
    match kind {
        ConstraintKind::NotNull(at) => {
            out.put_u8(0);
            out.put_u32(count(*at));
        }
        ConstraintKind::Unique { columns, primary, nulls_distinct, period } => {
            out.put_u8(1);
            put_positions(out, columns.iter());
            put_flag(out, *primary);
            put_flag(out, *nulls_distinct);
            put_optional(out, period.as_deref());
        }
        ConstraintKind::ForeignKey(fk) => {
            out.put_u8(2);
            foreign::put_foreign_key(out, fk);
        }
        ConstraintKind::Check { text, names, reads, horizon } => {
            out.put_u8(3);
            out.put_str(text);
            out.put_str(names);
            put_all(out, reads.iter(), put_name);
            put_horizon(out, horizon);
        }
        ConstraintKind::Connection(k) => graphs::put_connection(out, k),
    }
}

fn kind(r: &mut Reader<'_>) -> Result<ConstraintKind> {
    Ok(match r.u8()? {
        0 => ConstraintKind::NotNull(position(r)?),
        1 => {
            let (columns, primary, nulls_distinct) = (positions(r)?, flag(r)?, flag(r)?);
            ConstraintKind::Unique { columns, primary, nulls_distinct, period: optional(r)? }
        }
        2 => ConstraintKind::ForeignKey(foreign::foreign_key(r)?),
        3 => ConstraintKind::Check { text: r.str()?, names: r.str()?, reads: get_all(r, qualified)?, horizon: horizon(r)? },
        4 => ConstraintKind::Connection(graphs::connection(r)?),
        _ => return Err(r.corrupt("not a kind of constraint")),
    })
}

fn put_options(out: &mut Vec<u8>, options: &[(String, crate::value::Value)]) {
    put_all(out, options.iter(), |out, (name, v)| {
        out.put_str(name);
        put_value(out, v);
    });
}

fn options(r: &mut Reader<'_>) -> Result<Vec<(String, crate::value::Value)>> {
    get_all(r, |r| Ok((r.str()?, value(r)?)))
}

/// `table` in bytes.
pub(crate) fn put_table(out: &mut Vec<u8>, table: &TableDesc) {
    put_name(out, &table.name);
    put_all(out, table.columns.iter(), put_column);
    put_all(out, table.constraints.iter(), put_constraint);
    out.put_str(&table.engine);
    put_options(out, &table.options);
    out.put_u32(table.generation);
    // [ISO/IEC 9075:1992 §4.9] 0 for a persistent table. Else its kind, 1
    // global, 2 created local or 3 declared, and 1 for ON COMMIT DELETE ROWS.
    match table.temporary {
        None => out.put_u8(0),
        Some(Temporary { kind, delete_rows }) => {
            out.put_u8(match kind {
                TemporaryKind::Global => 1,
                TemporaryKind::CreatedLocal => 2,
                TemporaryKind::Declared => 3,
            });
            put_flag(out, delete_rows);
        }
    }
    structured::put_typed(out, table.typed.as_ref());
    // [ISO/IEC 9075-2:2023 §4.16.1] Each period descriptor.
    put_all(out, table.periods.iter(), |out, p| {
        out.put_str(&p.name);
        out.put_str(&p.start);
        out.put_str(&p.end);
        put_all(out, p.constraint.iter(), put_name);
    });
    // [EXTENSION] Its span tag, 0 for none (RULES.md D3771).
    out.put_u64(table.span);
}

/// The table `put_table` wrote.
pub(crate) fn table(r: &mut Reader<'_>) -> Result<TableDesc> {
    let (name, columns) = (qualified(r)?, get_all(r, column)?);
    let constraints = get_all(r, constraint)?;
    let (engine, options, generation) = (r.str()?, options(r)?, r.u32()?);
    let kind = match r.u8()? {
        0 => None,
        1 => Some(TemporaryKind::Global),
        2 => Some(TemporaryKind::CreatedLocal),
        3 => Some(TemporaryKind::Declared),
        _ => return Err(r.corrupt("not a kind of table")),
    };
    let temporary = kind.map(|kind| flag(r).map(|delete_rows| Temporary { kind, delete_rows })).transpose()?;
    let typed = structured::typed(r)?;
    let periods =
        get_all(r, |r| Ok(PeriodDesc { name: r.str()?, start: r.str()?, end: r.str()?, constraint: get_all(r, qualified)?.pop() }))?;
    Ok(TableDesc { name, columns, constraints, engine, options, generation, temporary, typed, periods, span: r.u64()? })
}

/// A constraint in bytes, its name, kind and attributes, and the domain
/// constraint it is a copy of, if one.
pub(crate) fn put_constraint(out: &mut Vec<u8>, c: &ConstraintDesc) {
    put_name(out, &c.name);
    put_kind(out, &c.kind);
    put_flag(out, c.attributes.deferrable);
    put_flag(out, c.attributes.initially_deferred);
    put_flag(out, c.domain.is_some());
    if let Some(domain) = &c.domain {
        put_name(out, domain);
    }
}

/// The constraint `put_constraint` wrote.
pub(crate) fn constraint(r: &mut Reader<'_>) -> Result<ConstraintDesc> {
    let (name, kind) = (qualified(r)?, kind(r)?);
    let attributes = ConstraintAttributes { deferrable: flag(r)?, initially_deferred: flag(r)? };
    let domain = if flag(r)? { Some(qualified(r)?) } else { None };
    Ok(ConstraintDesc { name, kind, attributes, domain })
}

/// [ISO/IEC 9075:1992 §11.21] `domain` in bytes. That is its name, type
/// and default, its constraints, its USAGE grants and its collation.
pub(crate) fn put_domain(out: &mut Vec<u8>, domain: &DomainDesc) {
    put_name(out, &domain.name);
    put_type(out, &domain.data_type);
    put_default(out, domain.default.as_ref());
    put_all(out, domain.constraints.iter(), put_constraint);
    put_usage(out, &domain.usage);
    put_some_name(out, domain.collation.as_ref());
}

/// The domain `put_domain` wrote.
pub(crate) fn domain(r: &mut Reader<'_>) -> Result<DomainDesc> {
    let (name, data_type, default) = (qualified(r)?, data_type(r)?, default(r)?);
    let constraints = get_all(r, constraint)?;
    let usage = usage(r)?;
    Ok(DomainDesc { name, data_type, default, constraints, usage, collation: some_name(r)? })
}

/// Each USAGE grant, its grantor, grantee (0 for PUBLIC, or 1 then the
/// name) and grant option.
pub(super) fn put_usage(out: &mut Vec<u8>, usage: &[UsageDesc]) {
    put_all(out, usage.iter(), |out, u| {
        out.put_str(&u.grantor);
        put_optional(out, u.grantee.as_deref());
        put_flag(out, u.grantable);
    });
}

/// The grants `put_usage` wrote.
pub(super) fn usage(r: &mut Reader<'_>) -> Result<Vec<UsageDesc>> {
    get_all(r, |r| {
        let grantor = r.str()?;
        let grantee = optional(r)?;
        Ok(UsageDesc { grantor, grantee, grantable: flag(r)? })
    })
}

/// `view` in bytes.
pub(crate) fn put_view(out: &mut Vec<u8>, view: &ViewDesc) {
    put_name(out, &view.name);
    put_all(out, view.columns.iter(), put_column);
    out.put_str(&view.query);
    out.put_str(&view.names);
    out.put_u8(match view.check_option {
        None => 0,
        Some(CheckLevels::Cascaded) => 1,
        Some(CheckLevels::Local) => 2,
    });
    put_flag(out, view.grouped);
    match &view.updates {
        None => out.put_u8(0),
        Some((table, columns)) => {
            out.put_u8(1);
            put_name(out, table);
            put_positions(out, columns.iter());
        }
    }
    put_all(out, view.reads.iter(), put_name);
    put_horizon(out, &view.horizon);
    match &view.underlying {
        None => out.put_u8(0),
        Some(u) => {
            out.put_u8(1);
            put_all(out, u.leaves.iter(), put_name);
            put_all(out, u.columns.iter(), |out, drawn| {
                put_all(out, drawn.iter(), |out, (table, column)| {
                    put_name(out, table);
                    out.put_str(column);
                });
            });
        }
    }
    structured::put_typed(out, view.typed.as_ref());
}

/// The view `put_view` wrote.
pub(crate) fn view(r: &mut Reader<'_>) -> Result<ViewDesc> {
    let (name, columns, query, names) = (qualified(r)?, get_all(r, column)?, r.str()?, r.str()?);
    let check_option = match r.u8()? {
        0 => None,
        1 => Some(CheckLevels::Cascaded),
        2 => Some(CheckLevels::Local),
        _ => return Err(r.corrupt("not a check option")),
    };
    let grouped = flag(r)?;
    let updates = if flag(r)? { Some((qualified(r)?, positions(r)?)) } else { None };
    let (reads, horizon) = (get_all(r, qualified)?, horizon(r)?);
    let underlying = if flag(r)? {
        let leaves = get_all(r, qualified)?;
        let drawn = get_all(r, |r| get_all(r, |r| Ok((qualified(r)?, r.str()?))))?;
        Some(Underlying { leaves, columns: drawn })
    } else {
        None
    };
    let typed = structured::typed(r)?;
    Ok(ViewDesc { name, columns, query, names, check_option, grouped, updates, reads, horizon, typed, underlying })
}

/// `privilege` in bytes.
pub(crate) fn put_privilege(out: &mut Vec<u8>, privilege: &PrivilegeDesc) {
    out.put_str(&privilege.grantor);
    match &privilege.grantee {
        None => out.put_u8(0),
        Some(grantee) => {
            out.put_u8(1);
            out.put_str(grantee);
        }
    }
    put_name(out, &privilege.table);
    let a = &privilege.actions;
    put_flag(out, a.select);
    put_flag(out, a.delete);
    put_positions(out, a.insert.iter());
    put_positions(out, a.update.iter());
    put_positions(out, a.references.iter());
    put_flag(out, a.trigger);
    put_flag(out, a.typed.hierarchy);
    put_all(out, a.typed.methods.iter(), put_name);
    put_flag(out, privilege.grantable);
}

/// The privilege `put_privilege` wrote.
pub(crate) fn privilege(r: &mut Reader<'_>) -> Result<PrivilegeDesc> {
    let grantor = r.str()?;
    let grantee = if flag(r)? { Some(r.str()?) } else { None };
    let table = qualified(r)?;
    let (select, delete) = (flag(r)?, flag(r)?);
    let mut columns = || positions(r).map(|p| p.into_iter().collect::<BTreeSet<usize>>());
    let (insert, update, references) = (columns()?, columns()?, columns()?);
    let (trigger, hierarchy) = (flag(r)?, flag(r)?);
    let methods = get_all(r, qualified)?.into_iter().collect();
    let actions = Actions { select, insert, delete, update, references, trigger, typed: TypedActions { hierarchy, methods } };
    Ok(PrivilegeDesc { grantor, grantee, table, actions, grantable: flag(r)? })
}

#[cfg(test)]
mod tests;
