//! [ISO/IEC 9075-2:2023 §7.6 SR11, GR5] A `<data change delta table>` in
//! a `<table reference>`. Its statement runs before the query is bound,
//! and the rows it gave are read with the subject table's columns
//! (RULES.md D174).

use super::from::{Bounds, FromItem};
use super::qualify;
use super::views::Source;
use crate::ast::{DeltaTable, Given};
use crate::catalog::{ColumnDesc, QualifiedName, TableDesc};
use crate::error::{Code, Result, SqlError};
use crate::exec::TransitionRows;
use crate::logical::LogicalPlan;

/// The rows given `d`. If its statement has not run yet, no rows, of its
/// subject table's columns, so that a prepared statement can be described.
fn given(b: &Bounds<'_>, d: &DeltaTable) -> Result<Given> {
    if let Some(given) = d.rows.given() {
        return Ok(given);
    }
    let subject = d.subject().filter(|_| d.rows.admitted()).ok_or_else(|| {
        SqlError::new(
            Code::SyntaxRule,
            "[ISO/IEC 9075-2:2023 §7.5 SR3, §7.17 SR2, §7.19 SR1, §11.32 SR7] a <data change delta table> stands only as the one \
             <table reference> of the FROM clause of a query specification: a cursor's query, a <with list element>'s, a SELECT \
             INTO's or an INSERT's; or as a MERGE's source; never in a subquery, a derived table or a view (RULES.md D175)",
        )
    })?;
    let name = qualify(subject, b.cx.schema);
    Ok((TransitionRows::new(b.cx.db.list_space()), name, None))
}

/// The columns of the subject `name` of a delta table, as `given` holds
/// them, or else as the catalog has them. Those are a base table's, or,
/// before the statement has run, a view's.
///
/// # Errors
///
/// SQLCODE -103 if `name` is neither.
fn subject_columns(b: &Bounds<'_>, name: &QualifiedName, given: Option<Vec<ColumnDesc>>) -> Result<Vec<ColumnDesc>> {
    if let Some(columns) = given {
        return Ok(columns);
    }
    let catalog = &b.cx.db.catalog;
    let columns = catalog.table(name).map(|t| t.columns.clone()).or_else(|| catalog.view(name).map(|v| v.columns.clone()));
    columns.ok_or_else(|| {
        SqlError::new(
            Code::SyntaxRule,
            format!("[ISO/IEC 9075-2:2023 §7.6 SR11] {name}, a <data change delta table>'s subject, is not a table"),
        )
    })
}

/// The delta table `d`, its first column at `offset` of the FROM row.
///
/// # Errors
///
/// SQLCODE -103 if it stands where no delta table's statement runs
/// (`QueryExpression::deltas`); -103 if its derived column list names
/// other than one column of each of the subject table's.
pub(super) fn delta_item(b: &Bounds<'_>, d: &DeltaTable, offset: usize) -> Result<FromItem> {
    let (rows, table, columns) = given(b, d)?;
    let mut columns = subject_columns(b, &table, columns)?;
    if let Some(names) = &d.columns {
        if names.len() != columns.len() {
            let msg =
                format!("[ISO/IEC 9075-2:2023 §7.6 SR12b ii 1] the derived column list names {} columns of {}", names.len(), columns.len());
            return Err(SqlError::new(Code::SyntaxRule, msg));
        }
        for (c, name) in columns.iter_mut().zip(names) {
            c.name.clone_from(name);
        }
    }
    // It is a table of no constraints, since its columns are not columns
    // of the subject table.
    for c in &mut columns {
        (c.default, c.generated, c.domain) = (None, None, None);
    }
    let ident = d.correlation.clone().unwrap_or_else(|| table.ident.clone());
    let name = QualifiedName { auth: String::new(), ident: ident.clone() };
    let names = columns.iter().map(|c| c.name.clone()).collect();
    let subject = Some(table);
    let desc = TableDesc {
        periods: Vec::new(),
        typed: None,
        name: name.clone(),
        columns,
        constraints: Vec::new(),
        engine: String::new(),
        options: Vec::new(),
        generation: 0,
        temporary: None,
        span: 0,
    };
    Ok(FromItem {
        table: name,
        at: d.at,
        correlation: Some(ident),
        desc,
        offset,
        source: Source::Derived(LogicalPlan::Transition { rows, names, subject }),
        nullable: false,
        common: Vec::new(),
        drawn: None,
        family: Vec::new(),
    })
}
