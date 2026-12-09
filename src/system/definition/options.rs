//! \[EXTENSION\] [ISO/IEC 9075:1992 §21.1] The Definition Schema's tables of
//! table options (RULES.md D41) and of indexes (RULES.md D34).
//!
//! * TABLE_OPTIONS shows, for each base table, each option its engine or a
//!   plug-in declares. A row gives who declared it, the value the table
//!   has, whether the table set it, its default, the values it takes, how a
//!   change of it is made, and what it does.
//! * INDEXES shows each index with its method and columns. An expression
//!   is written in parentheses (RULES.md D92). An index that enforces a
//!   UNIQUE or PRIMARY KEY constraint names it (RULES.md D3576). An index
//!   whose approximate searches decline until its graph is built again of
//!   its rows is not ready, and tells why (RULES.md D4288).
//! * INDEX_COLUMNS shows each key part of each index, a row a part, in
//!   key order, its column's name or its expression as written apart, so
//!   a name that holds a comma reads whole (RULES.md D3576).
//! * INDEX_OPTIONS shows each option of each index's method, as
//!   TABLE_OPTIONS shows a table's.

use std::sync::Arc;

use super::{Columns, defined, ids, long};
use crate::catalog::{ColumnDesc, ConstraintKind, IndexDesc, TableDesc};
use crate::storage::{Rebuild, Row, TableOption, option_value};
use crate::system::{Rows, Seen, SystemTable, catalog_name, number, text, yes};
use crate::value::Value;

/// The tables.
pub(super) fn tables() -> Vec<Arc<dyn SystemTable>> {
    vec![
        defined("TABLE_OPTIONS", table_options_columns, Rows::Infallible(table_options)),
        defined("INDEXES", indexes_columns, Rows::Infallible(indexes)),
        defined("INDEX_COLUMNS", index_columns_columns, Rows::Infallible(index_columns)),
        defined("INDEX_OPTIONS", index_options_columns, Rows::Infallible(index_options)),
    ]
}

fn indexes_columns() -> Vec<ColumnDesc> {
    Columns::of()
        .ids("TABLE", true)
        .id("INDEX_NAME", true)
        .id("METHOD_NAME", true)
        .data("IS_UNIQUE", true)
        .data("COLUMN_NAMES", false)
        .id("CONSTRAINT_NAME", false)
        .data("IS_READY", true)
        .data("NOT_READY_REASON", false)
        .done()
}

/// The indexes of the base tables, in order of table and name.
fn indexes(seen: &Seen<'_>) -> Vec<Row> {
    let catalog = catalog_name(seen);
    let mut rows = Vec::new();
    for (t, ix) in described_indexes(seen) {
        let columns = ix.part_names(t);
        let mut row: Row = ids(&catalog, &t.name).to_vec();
        row.extend([text(&ix.name), text(&ix.method), yes(ix.unique), long(&columns.join(", "))]);
        row.push(enforced(t, ix).map_or(Value::Null, text));
        let not_ready = seen.state.not_ready(&ix.name);
        row.extend([yes(not_ready.is_none()), not_ready.map_or(Value::Null, |why| long(&why))]);
        rows.push(row);
    }
    rows
}

/// \[EXTENSION\] (RULES.md D3576) The name of the UNIQUE or PRIMARY KEY
/// constraint of `t` that `ix` enforces, if it enforces one. Such an index
/// is unique, of no expression, and its key is the constraint's
/// (`TableDesc::key_columns`), as the table's indexes are made again by
/// that key when it changes (`db/alter.rs`).
fn enforced<'a>(t: &'a TableDesc, ix: &IndexDesc) -> Option<&'a str> {
    if !ix.unique || !ix.expressions.is_empty() {
        return None;
    }
    let constraint = t.constraints.iter().find(|c| match &c.kind {
        ConstraintKind::Unique { columns, period, .. } => t.key_columns(columns, period.as_deref()) == ix.columns,
        ConstraintKind::NotNull(_) | ConstraintKind::ForeignKey(_) | ConstraintKind::Check { .. } | ConstraintKind::Connection(_) => false,
    });
    constraint.map(|c| c.name.ident.as_str())
}

fn index_columns_columns() -> Vec<ColumnDesc> {
    Columns::of()
        .ids("TABLE", true)
        .id("INDEX_NAME", true)
        .number("ORDINAL_POSITION", true)
        .id("COLUMN_NAME", false)
        .data("EXPRESSION", false)
        .done()
}

/// \[EXTENSION\] (RULES.md D3576) Each key part of each index, in order of
/// table, index and place, from 1. A column's part has its name, and an
/// expression's its text as written, the other the null value.
fn index_columns(seen: &Seen<'_>) -> Vec<Row> {
    let catalog = catalog_name(seen);
    let mut rows = Vec::new();
    for (t, ix) in described_indexes(seen) {
        for (at, &column) in ix.columns.iter().enumerate() {
            let expression = ix.expressions.iter().find(|e| e.part == at);
            let name = match expression {
                Some(_) => Value::Null,
                None => t.columns.get(column).map_or(Value::Null, |c| text(&c.name)),
            };
            let mut row: Row = ids(&catalog, &t.name).to_vec();
            row.extend([text(&ix.name), number(at.saturating_add(1)), name, expression.map_or(Value::Null, |e| long(&e.text))]);
            rows.push(row);
        }
    }
    rows
}

/// Each index with its table, in order of table and name.
fn described_indexes<'a>(seen: &Seen<'a>) -> Vec<(&'a TableDesc, &'a IndexDesc)> {
    let mut tables = seen.state.catalog.tables();
    tables.sort_by(|a, b| (&a.name.auth, &a.name.ident).cmp(&(&b.name.auth, &b.name.ident)));
    let mut out = Vec::new();
    for t in tables {
        // An index being built, or built again, is not one yet.
        let mut of: Vec<_> = seen.state.catalog.indexes(&t.name).into_iter().filter(|ix| !seen.state.building.contains(&ix.name)).collect();
        of.sort_by(|a, b| a.name.cmp(&b.name));
        out.extend(of.into_iter().map(|ix| (t, ix)));
    }
    out
}

fn index_options_columns() -> Vec<ColumnDesc> {
    Columns::of()
        .ids("TABLE", true)
        .id("INDEX_NAME", true)
        .id("METHOD_NAME", true)
        .id("OPTION_NAME", true)
        .id("DECLARED_BY", false)
        .data("OPTION_VALUE", false)
        .data("VALUE_SOURCE", true)
        .data("DEFAULT_VALUE", false)
        .data("VALUE_KIND", true)
        .data("CHANGED_BY", false)
        .data("DESCRIPTION", false)
        .done()
}

/// Each option of each index, in order of table, index and name. They are
/// its method's and the plug-ins', and any it sets that none declares.
fn index_options(seen: &Seen<'_>) -> Vec<Row> {
    let catalog = catalog_name(seen);
    let mut rows = Vec::new();
    for (t, ix) in described_indexes(seen) {
        let own = seen.state.methods.get(&ix.method).map(|m| m.index_options()).unwrap_or_default();
        let declared = own.into_iter().map(|o| (ix.method.clone(), o)).chain(seen.state.index_options.iter().cloned());
        for (name, rest) in described(&declared.collect::<Vec<_>>(), &ix.options, ("INDEX", "REBUILD")) {
            let mut row: Row = ids(&catalog, &t.name).to_vec();
            row.extend([text(&ix.name), text(&ix.method), text(&name)]);
            row.extend(rest);
            rows.push(row);
        }
    }
    rows
}

fn table_options_columns() -> Vec<ColumnDesc> {
    Columns::of()
        .ids("TABLE", true)
        .id("ENGINE_NAME", true)
        .id("OPTION_NAME", true)
        .id("DECLARED_BY", false)
        .data("OPTION_VALUE", false)
        .data("VALUE_SOURCE", true)
        .data("DEFAULT_VALUE", false)
        .data("VALUE_KIND", true)
        .data("CHANGED_BY", false)
        .data("DESCRIPTION", false)
        .done()
}

/// Each option of each base table, in order of table and name. They are
/// its engine's and the plug-ins', and any it sets that none declares,
/// such as one of a plug-in not registered since the database was opened.
fn table_options(seen: &Seen<'_>) -> Vec<Row> {
    let catalog = catalog_name(seen);
    let mut tables = seen.state.catalog.tables();
    tables.sort_by(|a, b| (&a.name.auth, &a.name.ident).cmp(&(&b.name.auth, &b.name.ident)));
    let mut rows = Vec::new();
    for t in tables {
        let own = seen.state.engines.get(&t.engine).map(|e| e.table_options()).unwrap_or_default();
        let declared = own.into_iter().map(|o| (t.engine.clone(), o)).chain(seen.state.table_options.iter().cloned());
        for (name, rest) in described(&declared.collect::<Vec<_>>(), &t.options, ("TABLE", "REBUILD")) {
            let mut row: Row = ids(&catalog, &t.name).to_vec();
            row.extend([text(&t.engine), text(&name)]);
            row.extend(rest);
            rows.push(row);
        }
    }
    rows
}

/// The options `declared`, each with who declared it, of a table or index
/// that sets `set`, and those it sets that none declares, in order of name.
/// Each has its name, then who declared it, its value, its source (`own`,
/// the table's or index's, or DEFAULT), default, kind, how a change is made
/// (in place, or `rebuilt`), and what it does.
fn described(declared: &[(String, TableOption)], set: &[(String, Value)], (own, rebuilt): (&str, &str)) -> Vec<(String, Row)> {
    let options: Vec<TableOption> = declared.iter().map(|(_, o)| o.clone()).collect();
    let mut named: Vec<(String, Row)> = Vec::new();
    for (by, o) in declared {
        let value = option_value(&options, set, &o.name).map_or(Value::Null, |v| long(&v.to_string()));
        let source = if set.iter().any(|(n, _)| *n == o.name) { own } else { "DEFAULT" };
        let changed = match o.rebuild {
            Rebuild::No => "IN PLACE",
            Rebuild::Yes => rebuilt,
        };
        let row = vec![text(by), value, text(source), long(&o.default.to_string()), text(&o.kind.described()), text(changed), long(&o.doc)];
        named.push((o.name.clone(), row));
    }
    for (n, v) in set.iter().filter(|(n, _)| !options.iter().any(|o| o.name == *n)) {
        let row = vec![Value::Null, long(&v.to_string()), text(own), Value::Null, text("NOT DECLARED"), Value::Null, Value::Null];
        named.push((n.clone(), row));
    }
    named.sort_by(|a, b| a.0.cmp(&b.0));
    named
}
