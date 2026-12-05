//! [ISO/IEC 9075:1992 §21.3] The Definition Schema, DEFINITION_SCHEMA. Its
//! system tables have rows that describe what the catalog holds, and the
//! views of the Information Schema read them (`system/information.rs`).
//! "An implementation need do no more than simulate the existence of the
//! Definition Schema, as viewed through the Information Schema views"
//! \[§21.1\]. So each table's rows are made from the definitions as the
//! view reads it, and no statement but such a view's names one \[§21.1\].
//!
//! Each table has the columns §21.3 defines, of the domains of §21.2.27 to
//! §21.2.29. SQL_IDENTIFIER is CHARACTER VARYING(128)
//! (`system::identifier`), and CARDINAL_NUMBER is INTEGER. CHARACTER_DATA
//! is CHARACTER VARYING(ML), where ML is implementation-defined
//! \[§21.2.28\]. Here ML is the longest character string, 32767
//! characters. A longer text is shown as the null value, as
//! VIEW_DEFINITION's and CHECK_CLAUSE's are when they "cannot be
//! represented without truncation" [§21.3.9 Description 3, §21.3.16
//! Description 2]. There are no translations, so TRANSLATIONS has no rows.
//! SQL_LANGUAGES has one row, of the conformance claimed. That is to ISO
//! 9075 of 1987, the text of X3.135-1986, at Level 2, by direct invocation
//! (CONFORMANCE.md) [§21.3.26].
//!
//! The objects described are the base tables and views of the catalog,
//! the system tables but the Definition Schema's own, and the views of the
//! Information Schema. The one character set is SQL_TEXT [§10.4 SR3]. The
//! tables are split by subject across `definition/` (RULES.md R-SIZE-2).
//!
//! * `characters.rs` has the character set and collations [§21.3.23,
//!   §21.3.24], `descriptors.rs` the data type descriptors,
//!   `constraints.rs` the constraint tables, and `privileges.rs` the
//!   privilege tables and USERS.
//! * \[EXTENSION\] `options.rs` has the tables of table and index options
//!   and of indexes, `sequences.rs` those of sequence generators,
//!   `periods.rs` those of periods and `partitions.rs` those of partitions.
//! * `user_types.rs` has the user-defined types and `routines.rs` the
//!   SQL-invoked routines, with the routines each type's definition makes
//!   in `implicit.rs`.
//! * Of ISO/IEC 9075-11, `roles.rs` has the role authorizations,
//!   `triggers.rs` the triggers, `structured.rs` the structured types,
//!   `typed.rs` the typed tables, and `usage.rs` what routines, views,
//!   check constraints and generated columns depend on. `conformance.rs`
//!   and `sizing.rs` have the parts, features, implementation information
//!   and sizing items supported.
//! * Of ISO/IEC 9075-4, `modules.rs` has the SQL-server modules. Of
//!   ISO/IEC 9075-14, `xml_schemas.rs` has the registered XML Schemas.
//! * \[EXTENSION\] `graphs.rs`, `graph_statistics.rs`, `native.rs` and
//!   `graph_types.rs` have the property graphs, their statistics, the node
//!   and edge tables, and the graph types. `remarks.rs` has the remarks
//!   COMMENT ON sets.

mod characters;
mod conformance;
mod constraints;
mod descriptors;
mod future;
mod graph_statistics;
mod graph_types;
mod graphs;
mod implicit;
mod modules;
mod native;
mod options;
mod partitions;
mod periods;
mod privileges;
mod remarks;
mod roles;
mod routines;
mod sequences;
mod sizing;
mod structured;
#[cfg(test)]
mod tests;
mod triggers;
mod typed;
mod usage;
mod user_types;
mod xml_schemas;

use std::borrow::Cow;
use std::sync::{Arc, OnceLock};

use super::{
    DEFINITION_SCHEMA, Defined, INFORMATION_SCHEMA, Rows, Seen, SystemTable, cardinal, catalog_name, desc_of, identifier, number, text,
    text_column, yes,
};
use crate::ast::UserFunction;
use crate::binder::{system_view_columns, view_uses};
use crate::catalog::{CheckLevels, ColumnDefault, ColumnDesc, ConstraintDesc, QualifiedName, TemporaryKind, owner_of};
use crate::error::Result;
use crate::storage::Row;
use crate::value::Value;
use crate::value::datetime::Moment;

/// [ISO/IEC 9075:1992 §21.2.28] ML, the length of CHARACTER_DATA, which is
/// the length of the longest character string.
pub(super) const LONG: u32 = crate::value::MAX_CHARACTER_LENGTH;

/// [ISO/IEC 9075:1992 §10.4 SR3, §21.3.23 Description 5] The one
/// character set, and its collation [§21.3.24 Description 4]. Both are
/// SQL_TEXT, of INFORMATION_SCHEMA.
const SQL_TEXT: &str = "SQL_TEXT";

/// The Definition Schema's tables.
pub(super) fn tables() -> Vec<Arc<dyn SystemTable>> {
    let mut tables = vec![
        defined("SCHEMATA", schemata_columns, Rows::Infallible(schemata)),
        defined("DOMAINS", domains_columns, Rows::Infallible(domains)),
        defined("DOMAIN_CONSTRAINTS", domain_constraints_columns, Rows::Infallible(domain_constraints)),
        defined("TABLES", tables_columns, Rows::Fallible(described_tables)),
        defined("VIEWS", views_columns, Rows::Infallible(views)),
        defined("COLUMNS", columns_columns, Rows::Fallible(columns)),
        defined("VIEW_TABLE_USAGE", view_table_columns, Rows::Infallible(view_tables)),
        defined("VIEW_COLUMN_USAGE", view_column_columns, Rows::Fallible(view_columns)),
        defined("ASSERTIONS", assertions_columns, Rows::Infallible(assertions)),
        defined("SQL_LANGUAGES", languages_columns, Rows::Infallible(languages)),
    ];
    tables.extend(characters::tables());
    tables.extend(descriptors::tables());
    tables.extend(constraints::tables());
    tables.extend(privileges::tables());
    tables.extend(future::tables());
    tables.extend(remarks::tables());
    tables.extend(options::tables());
    tables.extend(sequences::tables());
    tables.extend(periods::tables());
    tables.extend(partitions::tables());
    tables.extend(user_types::tables());
    tables.extend(routines::tables());
    tables.extend(roles::tables());
    tables.extend(triggers::tables());
    tables.extend(modules::tables());
    tables.extend(graphs::tables());
    tables.extend(graph_statistics::tables());
    tables.extend(native::tables());
    tables.extend(graph_types::tables());
    tables.extend(structured::tables());
    tables.extend(typed::tables());
    tables.extend(usage::tables());
    tables.extend(xml_schemas::tables());
    tables.extend(conformance::tables());
    tables
}

/// The Definition Schema's table `name`.
pub(super) fn defined(name: &'static str, columns: fn() -> Vec<ColumnDesc>, rows: Rows) -> Arc<dyn SystemTable> {
    Arc::new(Defined { schema: DEFINITION_SCHEMA, name, columns, rows })
}

pub(super) use characters::{sql_text, usage};

/// The rows of a table of what there is none of.
pub(super) fn none(_: &Seen<'_>) -> Vec<Row> {
    Vec::new()
}

// ---------------------------------------------------------------------------
// Columns and values
// ---------------------------------------------------------------------------

/// The columns of a table of the Definition Schema, in order.
pub(super) struct Columns(Vec<ColumnDesc>);

impl Columns {
    /// None yet.
    pub(super) fn of() -> Columns {
        Columns(Vec::new())
    }

    /// Then a column `name` of SQL_IDENTIFIER, NOT NULL if `not_null`.
    pub(super) fn id(mut self, name: &str, not_null: bool) -> Columns {
        self.0.push(identifier(name, not_null));
        self
    }

    /// Then `prefix`_CATALOG, `prefix`_SCHEMA and `prefix`_NAME, of
    /// SQL_IDENTIFIER, which name an object.
    pub(super) fn ids(self, prefix: &str, not_null: bool) -> Columns {
        ["CATALOG", "SCHEMA", "NAME"].iter().fold(self, |c, part| c.id(&format!("{prefix}_{part}"), not_null))
    }

    /// Then a column `name` of CARDINAL_NUMBER.
    pub(super) fn number(mut self, name: &str, not_null: bool) -> Columns {
        self.0.push(cardinal(name, not_null));
        self
    }

    /// Then a column `name` of CARDINAL_NUMBER of a length, as wide as
    /// BIGINT. \[DESIGN\] A large object's length in characters, and in
    /// octets, passes INTEGER's greatest value (RULES.md D79).
    pub(super) fn length(mut self, name: &str, not_null: bool) -> Columns {
        let mut column = cardinal(name, not_null);
        if let crate::value::DataType::Exact { precision, .. } = &mut column.data_type {
            *precision = crate::value::BIGINT_PRECISION;
        }
        self.0.push(column);
        self
    }

    /// Then a column `name` of CHARACTER_DATA.
    pub(super) fn data(mut self, name: &str, not_null: bool) -> Columns {
        self.0.push(text_column((name, LONG), not_null));
        self
    }

    /// Then a column `name` of TIME_STAMP [ISO/IEC 9075-11:2006 draft
    /// §5.6].
    pub(super) fn time_stamp(mut self, name: &str) -> Columns {
        self.0.push(triggers::time_stamp(name));
        self
    }

    /// The columns.
    pub(super) fn done(self) -> Vec<ColumnDesc> {
        self.0
    }
}

/// The catalog, schema and name of object `name`, of the catalog `catalog`.
pub(super) fn ids(catalog: &Value, name: &QualifiedName) -> [Value; 3] {
    [catalog.clone(), text(&name.auth), text(&name.ident)]
}

/// The name of an object of INFORMATION_SCHEMA.
pub(super) fn information(ident: &str) -> QualifiedName {
    QualifiedName { auth: INFORMATION_SCHEMA.to_owned(), ident: ident.to_owned() }
}

/// `s` in a column of CHARACTER_DATA, or the null value if it is longer.
pub(super) fn long(s: &str) -> Value {
    if s.chars().count() > usize::try_from(LONG).unwrap_or(usize::MAX) { Value::Null } else { text(s) }
}

// ---------------------------------------------------------------------------
// The objects described
// ---------------------------------------------------------------------------

/// A table the Definition Schema describes, with its name, whether it is
/// a view, and its columns.
pub(super) struct Object<'a> {
    pub(super) name: QualifiedName,
    pub(super) view: bool,
    pub(super) columns: Cow<'a, [ColumnDesc]>,
}

/// [ISO/IEC 9075:1992 §21.3.8] Every table. First come the base tables and
/// views of the catalog. Then come the system tables in order of name,
/// without the Definition Schema's own. Last come the views of the
/// Information Schema.
///
/// # Errors
///
/// A view of the Information Schema does not bind, which is a defect.
pub(super) fn objects<'a>(seen: &Seen<'a>) -> Result<Vec<Object<'a>>> {
    let st = seen.state;
    // The database's own tables of DEFINITION_SCHEMA, which keep an
    // assertion's totals, are left out, as its system tables there are.
    let tables = st.catalog.tables().into_iter().filter(|t| t.name.auth != DEFINITION_SCHEMA).map(|t| Object {
        name: t.name.clone(),
        view: false,
        columns: Cow::Borrowed(t.columns.as_slice()),
    });
    let views =
        st.catalog.views().into_iter().map(|v| Object { name: v.name.clone(), view: true, columns: Cow::Borrowed(v.columns.as_slice()) });
    let mut system: Vec<Object<'_>> = st
        .system
        .values()
        .filter(|t| t.schema() != DEFINITION_SCHEMA && t.schema() != super::ST_DEFINITION_SCHEMA)
        .map(|t| {
            let desc = desc_of(&**t);
            Object { name: desc.name, view: false, columns: Cow::Owned(desc.columns) }
        })
        .collect();
    system.sort_by(|a, b| (&a.name.auth, &a.name.ident).cmp(&(&b.name.auth, &b.name.ident)));
    let mut all: Vec<Object<'_>> = tables.chain(views).chain(system).collect();
    for (v, columns) in super::information::views().iter().zip(information_columns(seen)?) {
        all.push(Object { name: super::spatial::name_of(v), view: true, columns: Cow::Borrowed(columns.as_slice()) });
    }
    Ok(all)
}

/// The columns of each view of the Information Schema, in order. They are
/// those of its query over the Definition Schema, whose columns are
/// constant, so the same in every database. They are found once, by
/// binding the views, and lent, never copied.
///
/// # Errors
///
/// A view does not bind, which is a defect.
fn information_columns(seen: &Seen<'_>) -> Result<&'static [Vec<ColumnDesc>]> {
    static FOUND: OnceLock<Vec<Vec<ColumnDesc>>> = OnceLock::new();
    if let Some(found) = FOUND.get() {
        return Ok(found);
    }
    let found = super::information::views().iter().map(|v| system_view_columns(seen.state, v)).collect::<Result<Vec<_>>>()?;
    Ok(FOUND.get_or_init(|| found))
}

/// [ISO/IEC 9075:1992 §21.3.4] Every schema. The catalog's come first, in
/// the order created. Then come those of the system tables,
/// ST_INFORMTN_SCHEMA and SF_INFORMTN_SCHEMA, in order of name.
pub(super) fn schemas(seen: &Seen<'_>) -> Vec<String> {
    let mut all: Vec<String> = seen.state.catalog.schemas().into_iter().map(str::to_owned).collect();
    let views = [super::ST_INFORMTN_SCHEMA, super::SF_INFORMTN_SCHEMA].map(str::to_owned);
    let mut system: Vec<String> = seen.state.system.keys().map(|t| t.auth.clone()).chain(views).filter(|s| !all.contains(s)).collect();
    system.sort_unstable();
    system.dedup();
    all.extend(system);
    all
}

// ---------------------------------------------------------------------------
// [§21.3.4] SCHEMATA
// ---------------------------------------------------------------------------

fn schemata_columns() -> Vec<ColumnDesc> {
    let columns = Columns::of().id("CATALOG_NAME", true).id("SCHEMA_NAME", true).id("SCHEMA_OWNER", true);
    columns.ids("DEFAULT_CHARACTER_SET", false).data("SQL_PATH", false).done()
}

/// Each schema, with its owner [ISO/IEC 9075:1992 §11.1 GR2]
/// (`owner_of`), its default character set SQL_TEXT; and SQL_PATH null,
/// as no `<schema definition>` here has a `<schema path specification>`
/// [ISO/IEC 9075-11:2006 draft §6.41 Description 5b].
fn schemata(seen: &Seen<'_>) -> Vec<Row> {
    let catalog = catalog_name(seen);
    let set = ids(&catalog, &information(SQL_TEXT));
    let owner = |s: &str| text(owner_of(&*seen.state.catalog, s));
    schemas(seen).iter().map(|s| [vec![catalog.clone(), text(s), owner(s)], set.to_vec(), vec![Value::Null]].concat()).collect()
}

// ---------------------------------------------------------------------------
// [§21.3.6] DOMAINS, [§21.3.7] DOMAIN_CONSTRAINTS
// ---------------------------------------------------------------------------

fn domains_columns() -> Vec<ColumnDesc> {
    Columns::of().ids("DOMAIN", true).data("DOMAIN_DEFAULT", false).done()
}

/// Each domain, with its default as its `<default option>` is written.
fn domains(seen: &Seen<'_>) -> Vec<Row> {
    let catalog = catalog_name(seen);
    seen.state
        .catalog
        .domains()
        .into_iter()
        .map(|d| [ids(&catalog, &d.name).to_vec(), vec![default_text(d.default.as_ref())]].concat())
        .collect()
}

fn domain_constraints_columns() -> Vec<ColumnDesc> {
    Columns::of().ids("CONSTRAINT", true).ids("DOMAIN", true).data("IS_DEFERRABLE", true).data("INITIALLY_DEFERRED", true).done()
}

/// Each constraint of each domain, deferrable or not and initially
/// deferred or not.
fn domain_constraints(seen: &Seen<'_>) -> Vec<Row> {
    let catalog = catalog_name(seen);
    let mut rows = Vec::new();
    for d in seen.state.catalog.domains() {
        for c in &d.constraints {
            let deferral = vec![yes(c.attributes.deferrable), yes(c.attributes.initially_deferred)];
            rows.push([ids(&catalog, &c.name).to_vec(), ids(&catalog, &d.name).to_vec(), deferral].concat());
        }
    }
    rows
}

/// A default as its `<default option>` is written [§11.5], or null if
/// there is none.
fn default_text(default: Option<&ColumnDefault>) -> Value {
    match default {
        None => Value::Null,
        Some(ColumnDefault::Value(v)) => long(&v.to_literal()),
        Some(ColumnDefault::User(f)) => text(match f {
            UserFunction::Current => "CURRENT_USER",
            UserFunction::Session => "SESSION_USER",
            UserFunction::System => "SYSTEM_USER",
            UserFunction::Role => "CURRENT_ROLE",
        }),
        Some(ColumnDefault::Datetime(moment, precision, local)) => text(&match (moment, local) {
            (Moment::Date, _) => "CURRENT_DATE".to_owned(),
            (Moment::Time, false) => format!("CURRENT_TIME({precision})"),
            (Moment::Timestamp, false) => format!("CURRENT_TIMESTAMP({precision})"),
            (Moment::Time, true) => format!("LOCALTIME({precision})"),
            (Moment::Timestamp, true) => format!("LOCALTIMESTAMP({precision})"),
        }),
    }
}

// ---------------------------------------------------------------------------
// [§21.3.19] ASSERTIONS, [§21.3.26] SQL_LANGUAGES
// ---------------------------------------------------------------------------

fn assertions_columns() -> Vec<ColumnDesc> {
    Columns::of().ids("CONSTRAINT", true).data("IS_DEFERRABLE", true).data("INITIALLY_DEFERRED", true).done()
}

/// [§21.3.19] Each assertion, deferrable or not and initially deferred or
/// not.
fn assertions(seen: &Seen<'_>) -> Vec<Row> {
    let catalog = catalog_name(seen);
    let deferral = |a: &ConstraintDesc| vec![yes(a.attributes.deferrable), yes(a.attributes.initially_deferred)];
    seen.state.catalog.assertions().into_iter().map(|a| [ids(&catalog, &a.name).to_vec(), deferral(a)].concat()).collect()
}

fn languages_columns() -> Vec<ColumnDesc> {
    ["YEAR", "CONFORMANCE", "INTEGRITY", "IMPLEMENTATION", "BINDING_STYLE", "PROGRAMMING_LANGUAGE"]
        .iter()
        .fold(Columns::of().data("SQL_LANGUAGE_SOURCE", true), |c, part| c.data(&format!("SQL_LANGUAGE_{part}"), false))
        .done()
}

/// [§21.3.26] The conformance claimed. It is ISO 9075:1987, at Level 2, of
/// the binding style DIRECT, of no programming language. Its integrity is
/// none, as of 1987 \[SQL_LANGUAGES_STANDARD_VALID_CHECK\].
fn languages(_: &Seen<'_>) -> Vec<Row> {
    vec![vec![text("ISO 9075"), text("1987"), text("2"), Value::Null, Value::Null, text("DIRECT"), Value::Null]]
}

// ---------------------------------------------------------------------------
// [§21.3.8] TABLES, [§21.3.9] VIEWS, [§21.3.10] COLUMNS
// ---------------------------------------------------------------------------

fn tables_columns() -> Vec<ColumnDesc> {
    let columns = typed::table_columns(Columns::of().ids("TABLE", true).data("TABLE_TYPE", true));
    columns.data("IS_INSERTABLE_INTO", true).data("COMMIT_ACTION", false).done()
}

/// [ISO/IEC 9075-2:2023 §4.17.6, §7.16 SR25, SR28, SR29] Whether `o` is
/// simply updatable, so insertable-into, as Feature T111 is not supported
/// [ISO/IEC 9075-11:2006 draft §6.50 Description 7b], and so each of its
/// columns is updatable. A base table of the catalog is, and so is an
/// updatable view of it. A system table, whose rows are made as it is read,
/// and a view of the Information Schema are neither \[§21.1\].
fn updatable(seen: &Seen<'_>, o: &Object<'_>) -> bool {
    let catalog = &*seen.state.catalog;
    if o.view { catalog.view(&o.name).is_some_and(|v| v.updates.is_some()) } else { catalog.table(&o.name).is_some() }
}

/// [ISO/IEC 9075-11:2006 draft §6.50 Description 4] The commit action of
/// table `name`. It is DELETE or PRESERVE for a temporary table, as its ON
/// COMMIT says, and null for any other.
fn commit_action(seen: &Seen<'_>, name: &QualifiedName) -> Value {
    let temporary = seen.state.catalog.table(name).and_then(|t| t.temporary);
    temporary.map_or(Value::Null, |t| text(if t.delete_rows { "DELETE" } else { "PRESERVE" }))
}

/// Each table, a BASE TABLE, a VIEW, or a GLOBAL or LOCAL TEMPORARY table
/// [§21.3.8], or \[EXTENSION\] SYSTEM VERSIONED, a system-versioned table
/// [ISO/IEC 9075-2:2023 §4.17.2.3]. A system table is a base table, as
/// INFORMATION_SCHEMA_CATALOG_NAME is \[§21.2.2\]. A row also gives what
/// makes a typed table or view typed (`typed::table_values`), whether the
/// table is insertable-into (`updatable`), and its commit action.
fn described_tables(seen: &Seen<'_>) -> Result<Vec<Row>> {
    let catalog = catalog_name(seen);
    let kind = |o: &Object<'_>| match (o.view, seen.state.catalog.table(&o.name).and_then(|t| t.temporary).map(|t| t.kind)) {
        (true, _) => "VIEW",
        (false, None) => {
            let versioned = seen.state.catalog.table(&crate::db::write::system_time::history_name(&o.name)).is_some();
            if versioned { "SYSTEM VERSIONED" } else { "BASE TABLE" }
        }
        (false, Some(TemporaryKind::Global)) => "GLOBAL TEMPORARY",
        (false, Some(TemporaryKind::CreatedLocal | TemporaryKind::Declared)) => "LOCAL TEMPORARY",
    };
    let row = |o: Object<'_>| {
        let typed = typed::table_values(&catalog, typed::typed(seen, &o.name));
        let more = vec![yes(updatable(seen, &o)), commit_action(seen, &o.name)];
        [ids(&catalog, &o.name).to_vec(), vec![text(kind(&o))], typed, more].concat()
    };
    Ok(objects(seen)?.into_iter().map(row).collect())
}

fn views_columns() -> Vec<ColumnDesc> {
    Columns::of().ids("TABLE", true).data("VIEW_DEFINITION", false).data("CHECK_OPTION", true).data("IS_UPDATABLE", true).done()
}

/// Each view, with its query as written, and its check option. That is the
/// `<levels clause>` of WITH CHECK OPTION, or CASCADED when none is written
/// [§11.19 SR13]. A row also tells whether the view is updatable
/// [X3.135-1986 §6.5 SR3]. A view of the Information Schema is not
/// updatable \[§21.1\].
fn views(seen: &Seen<'_>) -> Vec<Row> {
    let catalog = catalog_name(seen);
    let mut rows: Vec<Row> = seen
        .state
        .catalog
        .views()
        .into_iter()
        .map(|v| {
            let check = text(match v.check_option {
                Some(CheckLevels::Cascaded) => "CASCADED",
                Some(CheckLevels::Local) => "LOCAL",
                None => "NONE",
            });
            [ids(&catalog, &v.name).to_vec(), vec![long(&v.query), check, yes(v.updates.is_some())]].concat()
        })
        .collect();
    for v in super::information::views() {
        rows.push([ids(&catalog, &super::spatial::name_of(v)).to_vec(), vec![long(v.query), text("NONE"), yes(false)]].concat());
    }
    rows
}

fn columns_columns() -> Vec<ColumnDesc> {
    let columns = Columns::of()
        .ids("TABLE", true)
        .id("COLUMN_NAME", true)
        .number("ORDINAL_POSITION", true)
        .ids("DOMAIN", false)
        .data("COLUMN_DEFAULT", false)
        .data("IS_NULLABLE", false)
        .data("IS_SELF_REFERENCING", true);
    // [EXTENSION] IS_HIDDEN tells whether the column is a pseudo-column,
    // which `*` skips (the property graph implementation standard's §4.2).
    sequences::generation_columns(columns).data("IS_UPDATABLE", true).data("IS_HIDDEN", true).done()
}

/// Each column of each table, at its position from 1, with its domain. A
/// row gives the column's own default as its `<default option>` would be
/// written [§11.5], or none if it has only its domain's. The column is
/// nullable unless constrained NOT NULL. A row also tells whether it is a
/// typed table's self-referencing column (`typed::self_referencing`), its
/// identity and generation (`sequences::generation_values`), whether it is
/// updatable (`updatable`) [ISO/IEC 9075-2:2023 §4.17.6], and whether it is
/// hidden. Each column of a table is updatable, or none is.
fn columns(seen: &Seen<'_>) -> Result<Vec<Row>> {
    let catalog = catalog_name(seen);
    let mut rows = Vec::new();
    for o in objects(seen)? {
        let typed = typed::typed(seen, &o.name);
        let updates = yes(updatable(seen, &o));
        for (at, c) in o.columns.iter().enumerate() {
            let null = || vec![Value::Null, Value::Null, Value::Null];
            let domain = c.domain.as_ref().map_or_else(null, |d| ids(&catalog, &d.name).to_vec());
            let own = vec![default_text(c.default.as_ref()), yes(!c.not_null), typed::self_referencing(typed, &c.name)];
            let generation = sequences::generation_values(c);
            let row = [vec![text(&c.name), number(at.saturating_add(1))], domain, own, generation, vec![updates.clone(), yes(c.hidden())]]
                .concat();
            rows.push([ids(&catalog, &o.name).to_vec(), row].concat());
        }
    }
    Ok(rows)
}

// ---------------------------------------------------------------------------
// [§21.3.11] VIEW_TABLE_USAGE, [§21.3.12] VIEW_COLUMN_USAGE
// ---------------------------------------------------------------------------

fn view_table_columns() -> Vec<ColumnDesc> {
    Columns::of().ids("VIEW", true).ids("TABLE", true).done()
}

/// Each table each view of the catalog names, in subqueries too, once.
/// The Information Schema's views read the Definition Schema, which "cannot
/// be accessed" \[§21.1\], so they are not among them.
fn view_tables(seen: &Seen<'_>) -> Vec<Row> {
    let catalog = catalog_name(seen);
    let mut rows = Vec::new();
    for v in seen.state.catalog.views() {
        let mut named: Vec<&QualifiedName> = Vec::new();
        for t in &v.reads {
            if !named.contains(&t) {
                named.push(t);
            }
        }
        rows.extend(named.into_iter().map(|t| [ids(&catalog, &v.name), ids(&catalog, t)].concat()));
    }
    rows
}

fn view_column_columns() -> Vec<ColumnDesc> {
    Columns::of().ids("VIEW", true).ids("TABLE", true).id("COLUMN_NAME", true).done()
}

/// Each column of a table or view each view of the catalog references,
/// explicitly or by `*`, once, as its query binds now.
///
/// # Errors
///
/// A view's query does not bind.
fn view_columns(seen: &Seen<'_>) -> Result<Vec<Row>> {
    let catalog = catalog_name(seen);
    let mut rows = Vec::new();
    for v in seen.state.catalog.views() {
        for (t, c) in view_uses(seen.state, v)? {
            rows.push([ids(&catalog, &v.name).to_vec(), ids(&catalog, &t).to_vec(), vec![text(&c)]].concat());
        }
    }
    Ok(rows)
}
