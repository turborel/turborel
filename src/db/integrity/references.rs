//! \[EXTENSION\] Referential constraints at the end of a statement [ISO/IEC
//! 9075:1992 §11.8]. This module finds whether a row's referencing values
//! match [GR2, §8.10], the rows that match a referenced row [GR3], and NO
//! ACTION. The referential actions are in `integrity/actions.rs`.
//!
//! Each search reads a row at a time. Through an index, it reads a key's
//! rows as they are taken. So a check stops at the first row it needs, and
//! the rows an action is for are held as a list that spills (RULES.md D34,
//! D38).

mod spanned;

use std::ops::ControlFlow;
use std::sync::Arc;

use crate::catalog::{ForeignKey, MatchType, QualifiedName, TableDesc};
use crate::db::{State, api};
use crate::error::{Code, Result, fail};
use crate::exec::HeldRows;
use crate::spill::ListSpace;
use crate::storage::{Near, Row, RowId, project};
use crate::txn::Txn;
use crate::value::{Value, compare};

/// What is called with each row a search finds, with its id. It says
/// whether to go on to the next.
pub(super) type Visit<'a> = &'a mut dyn FnMut(RowId, Row) -> Result<ControlFlow<()>>;

impl State {
    /// [§11.8 GR2, §8.10 GR2-GR4] Whether `values`, of a foreign key's
    /// referencing columns, match a row of its referenced table. With no
    /// match type, values with any null match. With FULL, values all null
    /// match, and values partly null do not. With PARTIAL, values all null
    /// match, and else those not null must equal a row's.
    pub(super) fn matches(&self, tx: &Txn, fk: &ForeignKey, values: &[Value]) -> Result<bool> {
        match wanted(fk, values) {
            ControlFlow::Break(decided) => Ok(decided),
            ControlFlow::Continue((columns, wanted)) => self.family_has_row_with(tx, &fk.table, &columns, &wanted),
        }
    }

    /// [ISO/IEC 9075-2:2023 §4.17.9] Whether `table`, or one of its proper
    /// subtables, whose rows' superrows are its rows, has a row of `values`
    /// in `columns`.
    fn family_has_row_with(&self, tx: &Txn, table: &QualifiedName, columns: &[usize], values: &[Value]) -> Result<bool> {
        for member in self.family(table) {
            if self.has_row_with(tx, &member, columns, values)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether a row of `table` has `columns` equal to `values` [§8.2],
    /// none null. The first found ends the search.
    fn has_row_with(&self, tx: &Txn, table: &QualifiedName, columns: &[usize], values: &[Value]) -> Result<bool> {
        let mut found = false;
        self.each_row_with(tx, table, (columns, values), &mut |_, _| {
            found = true;
            Ok(ControlFlow::Break(()))
        })?;
        Ok(found)
    }

    /// Calls `each` with the rows of `table`, with their ids, whose
    /// `columns` equal `values` [§8.2], none null, until it breaks. They are
    /// read through an index of exactly those columns if there is one, its
    /// rows of the key read as taken (`Index::key_rows`). Else the table is
    /// read in full, a row at a time.
    pub(super) fn each_row_with(
        &self,
        tx: &Txn,
        table: &QualifiedName,
        (columns, values): (&[usize], &[Value]),
        each: Visit<'_>,
    ) -> Result<()> {
        // [EXTENSION] Its own range's rows, then those of the other ranges
        // its table spans (RULES.md D3785).
        let mut broke = false;
        self.each_row_with_here(tx, table, (columns, values), &mut |id, row| {
            let flow = each(id, row)?;
            broke = flow.is_break();
            Ok(flow)
        })?;
        if broke {
            return Ok(());
        }
        self.each_elsewhere(tx, table, (columns, values, &|_| true), each)
    }

    /// `each_row_with`'s work on its own range's rows.
    fn each_row_with_here(&self, tx: &Txn, table: &QualifiedName, (columns, values): (&[usize], &[Value]), each: Visit<'_>) -> Result<()> {
        // Values compare by each column's collation, as an index of it holds them.
        let wanted = self.normal(table, columns, values)?;
        // A row's values that cannot be collated fail the search. They are
        // never taken as unequal, which would decide the constraint wrongly.
        let equal = |row: &Row| -> Result<bool> {
            let Some(v) = project(row, columns) else { return Ok(false) };
            Ok(self.normal(table, columns, &v)?.iter().zip(&wanted).all(|(x, y)| equals(x, y)))
        };
        let index = self
            .catalog
            .indexes(table)
            .into_iter()
            .find(|ix| ix.columns.len() == columns.len() && ix.columns.iter().all(|c| columns.contains(c)));
        let Some(ix) = index else {
            return self.each_row_where_here(tx, table, &|_| true, &mut |id, row| {
                if equal(&row)? { each(id, row) } else { Ok(ControlFlow::Continue(())) }
            });
        };
        self.read_lock(tx, table)?;
        let storage = self.storage_of(table)?;
        let key: Option<Vec<Value>> =
            ix.columns.iter().map(|c| columns.iter().position(|x| x == c).and_then(|at| values.get(at)).cloned()).collect();
        let key = ix.key_values(key.ok_or_else(|| api("[DESIGN] an index key is not the values looked up"))?);
        // The key's rows are read as they are taken, so a search that stops
        // at the first never holds the rest. `near` is what the table keeps
        // from one row's read to the next.
        let mut near = Near::default();
        for found in Arc::clone(self.index_of(&ix.name)?).key_rows(&key) {
            let id = found?;
            let Some(row) = storage.get_near(tx.id, id, None, &mut near)? else { continue };
            if !equal(&row)? {
                continue;
            }
            if each(id, row)?.is_break() {
                break;
            }
        }
        Ok(())
    }

    /// Calls `each` with the rows of `table`, with their ids, that `keep`
    /// keeps, until it breaks. The table is read in full, a row at a time.
    pub(in crate::db) fn each_row_where(
        &self,
        tx: &Txn,
        table: &QualifiedName,
        keep: &dyn Fn(&Row) -> bool,
        each: Visit<'_>,
    ) -> Result<()> {
        // [EXTENSION] Its own range's rows, then those of the other ranges
        // its table spans (RULES.md D3785).
        let mut broke = false;
        self.each_row_where_here(tx, table, keep, &mut |id, row| {
            let flow = each(id, row)?;
            broke = flow.is_break();
            Ok(flow)
        })?;
        if broke {
            return Ok(());
        }
        self.each_elsewhere(tx, table, (&[], &[], keep), each)
    }

    /// `each_row_where`'s work on its own range's rows.
    fn each_row_where_here(&self, tx: &Txn, table: &QualifiedName, keep: &dyn Fn(&Row) -> bool, each: Visit<'_>) -> Result<()> {
        self.read_lock(tx, table)?;
        let width = self.catalog.table(table).map_or(0, |t| t.columns.len());
        let all: Vec<usize> = (0..width).collect();
        for read in Arc::clone(self.storage_of(table)?).scan(tx.id, &all) {
            let (id, row) = read?;
            if !keep(&row) {
                continue;
            }
            if each(id, row)?.is_break() {
                break;
            }
        }
        Ok(())
    }

    /// [§11.8 GR3] The rows of `child` that match a referenced row whose
    /// referenced values are `key`, by `fk`. All are found before any is
    /// acted on, held in `space` as a statement's object rows are (RULES.md
    /// D38).
    pub(super) fn matching_rows(
        &self,
        tx: &Txn,
        (child, fk): (&TableDesc, &ForeignKey),
        key: &[Value],
        space: ListSpace,
    ) -> Result<HeldRows<(RowId, Row)>> {
        let mut found = HeldRows::new(space);
        let mut keep = |id, row| found.push((id, row)).map(|()| ControlFlow::Continue(()));
        match fk.match_type {
            // They match by equal values, so a key with a null matches none.
            MatchType::Simple | MatchType::Full => {
                if !key.iter().any(Value::is_null) {
                    self.each_row_with(tx, &child.name, (&fk.columns, key), &mut keep)?;
                }
            }
            MatchType::Partial => {
                let matching = |row: &Row| project(row, &fk.columns).is_some_and(|v| partially(&v, key));
                self.each_row_where(tx, &child.name, &matching, &mut keep)?;
            }
        }
        Ok(found)
    }

    /// [§11.8 GR2] NO ACTION. Once `old`, a row of the table foreign key
    /// `fk` (`name`) of `child` references, is deleted, or row `id` is
    /// updated from it, every row that matched it must still match.
    pub(super) fn check_referenced(
        &self,
        tx: &Txn,
        (child, name, fk): (&TableDesc, &QualifiedName, &ForeignKey),
        old: &Row,
        id: Option<RowId>,
    ) -> Result<()> {
        if self.orphans(tx, (child, fk), old, id)? {
            return fail(
                Code::Constraint,
                format!(
                    "[ISO/IEC 9075:1992 §11.8 GR2] a row of {} references a row of {} no longer there: FOREIGN KEY {name}",
                    child.name, fk.table
                ),
            );
        }
        Ok(())
    }

    /// Whether rows of `child` that matched what `old`, a row of `fk`'s
    /// referenced table, was, by `fk`, match no row now that it was deleted
    /// or row `id` was updated from it.
    fn orphans(&self, tx: &Txn, (child, fk): (&TableDesc, &ForeignKey), old: &Row, id: Option<RowId>) -> Result<bool> {
        let key = project(old, &fk.referenced).ok_or_else(|| api(format!("[DESIGN] a row of {} is short", fk.table)))?;
        if fk.period.is_some() {
            return self.temporal_orphans(tx, (child, fk), old, &key);
        }
        if fk.match_type == MatchType::Partial {
            // Each matching row in turn, until one matches no row now.
            let mut orphaned = false;
            let matching = |row: &Row| project(row, &fk.columns).is_some_and(|v| partially(&v, &key));
            self.each_row_where(tx, &child.name, &matching, &mut |_, row| {
                orphaned = !self.matches_row(tx, (child, fk), &row)?;
                Ok(if orphaned { ControlFlow::Break(()) } else { ControlFlow::Continue(()) })
            })?;
            return Ok(orphaned);
        }
        if key.iter().any(Value::is_null) {
            return Ok(false);
        }
        if let Some(id) = id {
            let now = self.row_at(tx, &fk.table, id)?;
            let normal = self.normal(&fk.table, &fk.referenced, &key)?;
            let row_now = now.as_ref().and_then(|r| project(r, &fk.referenced));
            if row_now.map(|k| self.normal(&fk.table, &fk.referenced, &k)).transpose()?.is_some_and(|k| same(&k, &normal)) {
                return Ok(false);
            }
        }
        if self.family_has_row_with(tx, &fk.table, &fk.referenced, &key)? {
            return Ok(false);
        }
        self.has_row_with(tx, &child.name, &fk.columns, &key)
    }
}

/// [§11.8 GR2, §8.10 GR2-GR4] What `values`, of foreign key `fk`'s
/// referencing columns, need of a referenced row. They need nothing if
/// they match whatever it has (`Break(true)`) or match nothing
/// (`Break(false)`). Else they need its values in the referenced columns
/// given.
pub(super) fn wanted(fk: &ForeignKey, values: &[Value]) -> ControlFlow<bool, (Vec<usize>, Vec<Value>)> {
    let nulls = values.iter().filter(|v| v.is_null()).count();
    if nulls == values.len() {
        return ControlFlow::Break(true);
    }
    if nulls > 0 && fk.match_type != MatchType::Partial {
        return ControlFlow::Break(fk.match_type == MatchType::Simple);
    }
    // Those not null, which with no match type or FULL are all of them.
    ControlFlow::Continue(fk.referenced.iter().zip(values).filter(|(_, v)| !v.is_null()).map(|(&c, v)| (c, v.clone())).unzip())
}

/// [§11.8 GR3b i] Whether referencing `values` match referenced `key` with
/// MATCH PARTIAL. One at least is not null, and each not null equals its
/// referenced value.
pub(super) fn partially(values: &[Value], key: &[Value]) -> bool {
    values.iter().any(|v| !v.is_null()) && values.iter().zip(key).all(|(v, k)| v.is_null() || equals(v, k))
}

/// Whether `a` equals `b` [§8.2]. A null equals nothing.
fn equals(a: &Value, b: &Value) -> bool {
    compare(a, b) == Some(std::cmp::Ordering::Equal)
}

/// Whether `a` and `b` are not distinct [ISO/IEC 9075:1992 §3.1], which
/// is to say equal, or both null.
pub(super) fn same_value(a: &Value, b: &Value) -> bool {
    (a.is_null() && b.is_null()) || equals(a, b)
}

/// Whether the values `a` and `b` are not distinct, each pair.
fn same(a: &[Value], b: &[Value]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_value(x, y))
}
