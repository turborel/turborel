//! \[EXTENSION\] A referenced table as it was before a statement [ISO/IEC
//! 9075:1992 §11.8 GR4], for the referential actions of MATCH PARTIAL
//! (`integrity/actions.rs`). Its rows are held as a list that spills, made
//! once for each table. A row's referencing values not null are compared
//! with some set of its columns [GR3b i]. For each such set there is a
//! lookup of its rows by their values there, made by one pass over them
//! when first needed. So the rows each row matched are found without
//! reading the table again for each.
//!
//! The lookups are a map that spills (`spill/map.rs`, RULES.md D38). Its
//! keys are a lookup's columns' values as an index encodes them
//! (`engine/key.rs`), which are the same bytes for values equal by
//! comparison. Under each key is the place of its last row. Under each
//! place are its row's id and the place of the row of the key before it.
//! A value not exactly of its column's type has no such bytes, so the
//! rows are then compared with the values one by one.
//!
//! ```text
//! head: 0 (u8), the lookup's number u32, the key -> its last row's place u64
//! row:  1 (u8), its place u64 -> its id u64, the place before u64 (0: none)
//! ```

use std::ops::ControlFlow;

use super::Effect;
use super::references::partially;
use crate::bytes::{Put, Reader};
use crate::catalog::QualifiedName;
use crate::db::{State, api};
use crate::engine::key::anchor;
use crate::error::Result;
use crate::exec::HeldRows;
use crate::spill::ListSpace;
use crate::spill::map::SpillMap;
use crate::storage::{Row, RowId, project};
use crate::txn::Txn;
use crate::value::{DataType, Value};

/// The kinds of a key of the lookups' map (above).
const HEAD: u8 = 0;
const PLACE: u8 = 1;
/// The place of no row, because places count from 1.
const NONE: u64 = 0;

#[cfg(test)]
std::thread_local! {
    /// How many rows of tables as they were before a statement this thread
    /// has read, so a test sees the reads a statement's actions make.
    pub(super) static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Counts a row read, for tests.
fn read_one() {
    #[cfg(test)]
    READS.with(|n| n.set(n.get().saturating_add(1)));
}

/// \[DESIGN\] A table as it was before a statement, and its lookups.
pub(super) struct Before {
    /// The table.
    pub(super) table: QualifiedName,
    rows: HeldRows<(RowId, Row)>,
    /// Its columns' types.
    types: Vec<DataType>,
    /// The columns of each lookup made, by its number, and whether it
    /// holds every row with no null there.
    lookups: Vec<(Vec<usize>, bool)>,
    map: SpillMap,
    /// The place of the last row put in a lookup.
    places: u64,
    space: ListSpace,
}

impl Before {
    /// [§11.8 GR3b i, GR4] The rows that a row whose referencing values are
    /// `values`, of the referenced columns `referenced`, matched. Their
    /// values there equal those not null, of which there is one at least.
    ///
    /// # Errors
    ///
    /// The spill area's.
    pub(super) fn matched(&mut self, referenced: &[usize], values: &[Value]) -> Result<HeldRows<RowId>> {
        let mut out = HeldRows::new(self.space.clone());
        let (columns, wanted): (Vec<usize>, Vec<&Value>) = referenced.iter().zip(values).filter(|(_, v)| !v.is_null()).unzip();
        if columns.is_empty() {
            return Ok(out);
        }
        let key = key_of(&self.types, &columns, wanted.into_iter());
        let lookup = match key {
            Some(_) => self.lookup(&columns)?,
            None => None,
        };
        match (lookup, key) {
            (Some(number), Some(key)) => self.chain(number, &key, &mut out)?,
            (None, _) | (_, None) => self.rows.visit(&mut |(id, row)| {
                read_one();
                if project(row, referenced).is_some_and(|k| partially(values, &k)) { out.push(*id) } else { Ok(()) }
            })?,
        }
        Ok(out)
    }

    /// The number of the lookup on `columns`, made by a pass over the rows
    /// if there is none yet. It is none if a row's value there is not
    /// exactly of its column's type.
    fn lookup(&mut self, columns: &[usize]) -> Result<Option<u32>> {
        if let Some(at) = self.lookups.iter().position(|(c, _)| c == columns) {
            return Ok(self.lookups.get(at).and_then(|(_, whole)| whole.then(|| u32::try_from(at).ok())).flatten());
        }
        let number = u32::try_from(self.lookups.len()).map_err(|_| api("[DESIGN] too many lookups of a table before a statement"))?;
        let (types, map, places) = (&self.types, &mut self.map, &mut self.places);
        let mut whole = true;
        self.rows.visit(&mut |(id, row)| {
            read_one();
            let values: Option<Vec<&Value>> = columns.iter().map(|&c| row.get(c)).collect();
            let Some(values) = values.filter(|v| !v.iter().any(|x| x.is_null())) else { return Ok(()) };
            let Some(key) = key_of(types, columns, values.into_iter()) else {
                whole = false;
                return Ok(());
            };
            let head = head_key(number, &key);
            let before = map.get(&head)?.map_or(Ok(NONE), |at| Reader::new(&at, "lookup").u64())?;
            *places = places.saturating_add(1);
            let mut entry = Vec::new();
            entry.put_u64(*id);
            entry.put_u64(before);
            map.insert(&place_key(*places), &entry)?;
            map.insert(&head, &places.to_le_bytes())
        })?;
        self.lookups.push((columns.to_vec(), whole));
        Ok(whole.then_some(number))
    }

    /// Adds to `out` the rows lookup `number` holds under `key`.
    fn chain(&self, number: u32, key: &[u8], out: &mut HeldRows<RowId>) -> Result<()> {
        let mut at = match self.map.get(&head_key(number, key))? {
            Some(head) => Reader::new(&head, "lookup").u64()?,
            None => NONE,
        };
        while at != NONE {
            let entry = self.map.get(&place_key(at))?.ok_or_else(|| api("[DESIGN] a lookup's row is missing"))?;
            let mut r = Reader::new(&entry, "lookup");
            out.push(r.u64()?)?;
            at = r.u64()?;
        }
        Ok(())
    }
}

/// The bytes of `values`, of `columns` of a table whose columns' types are
/// `types`, as an index encodes them. They are none if one is not exactly
/// of its column's type, or is null.
fn key_of<'v>(types: &[DataType], columns: &[usize], values: impl Iterator<Item = &'v Value>) -> Option<Vec<u8>> {
    let mut key = Vec::new();
    for (c, v) in columns.iter().zip(values) {
        let at = anchor(v, types.get(*c)?)?;
        if !at.exact {
            return None;
        }
        key.extend(at.key);
    }
    Some(key)
}

/// The map's key of the last row under `key` in lookup `number`.
fn head_key(number: u32, key: &[u8]) -> Vec<u8> {
    let mut out = vec![HEAD];
    out.put_u32(number);
    out.extend_from_slice(key);
    out
}

/// The map's key of the row at `place`.
fn place_key(place: u64) -> Vec<u8> {
    let mut out = vec![PLACE];
    out.put_u64(place);
    out
}

impl State {
    /// [§11.8 GR4] `table` as it was before the statement that did `done`,
    /// its rows held as a list that spills, in `space`. The rows are as
    /// they are now, but for the rows it changed, each as it was first. A
    /// row it inserted is left out. The ids of the rows it changed are kept
    /// in a map that spills.
    ///
    /// # Errors
    ///
    /// The table's and the spill area's.
    pub(super) fn before_statement(
        &self,
        tx: &Txn,
        table: &QualifiedName,
        done: &mut HeldRows<Effect>,
        space: &ListSpace,
    ) -> Result<Before> {
        let (changed, mut rows) = first_states(table, done, space)?;
        self.each_row_where(tx, table, &|_| true, &mut |id, row| {
            if !changed.contains(&id.to_le_bytes())? {
                rows.push((id, row))?;
            }
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(self.before_of(table, rows, space))
    }

    /// [ISO/IEC 9075-2:2023 §15.18 GR7] The rows of `table` the statement
    /// that did `done` changed, each as it was first, leaving out a row it
    /// inserted. It gives their ids, in a map that spills, and those rows as
    /// a `Before`. With the rows it did not change, as they are, they are
    /// the table as it was.
    ///
    /// # Errors
    ///
    /// The spill area's.
    pub(super) fn before_changed(
        &self,
        table: &QualifiedName,
        done: &mut HeldRows<Effect>,
        space: &ListSpace,
    ) -> Result<(SpillMap, Before)> {
        let (changed, rows) = first_states(table, done, space)?;
        Ok((changed, self.before_of(table, rows, space)))
    }

    /// `table` of `rows`, as a `Before` with no lookups yet.
    fn before_of(&self, table: &QualifiedName, rows: HeldRows<(RowId, Row)>, space: &ListSpace) -> Before {
        let types = self.catalog.table(table).map(|t| t.columns.iter().map(|c| c.data_type.clone()).collect()).unwrap_or_default();
        let (map, space) = (SpillMap::new(space.clone()), space.clone());
        Before { table: table.clone(), rows, types, lookups: Vec::new(), map, places: NONE, space }
    }
}

/// The ids of the rows of `table` that `done` changed, in a map that
/// spills, and each one's first state, which is what it was before the
/// statement. A row it inserted has none.
fn first_states(table: &QualifiedName, done: &mut HeldRows<Effect>, space: &ListSpace) -> Result<(SpillMap, HeldRows<(RowId, Row)>)> {
    let (mut changed, mut rows) = (SpillMap::new(space.clone()), HeldRows::new(space.clone()));
    done.visit(&mut |effect| {
        let (t, id, was) = effect_row(effect);
        if t != table || changed.contains(&id.to_le_bytes())? {
            return Ok(());
        }
        changed.insert(&id.to_le_bytes(), &[])?;
        match was {
            Some(old) => rows.push((id, old.clone())),
            None => Ok(()),
        }
    })?;
    Ok((changed, rows))
}

/// The table, row and old values of what `effect` did. A row inserted has
/// no old values.
fn effect_row(effect: &Effect) -> (&QualifiedName, RowId, Option<&Row>) {
    match effect {
        Effect::Inserted { table, id } => (table, *id, None),
        Effect::Updated { table, id, old, .. } | Effect::Deleted { table, id, old } => (table, *id, Some(old)),
    }
}

// Unit tests of the rows read of a table as it was, linear in its rows and
// in those matching (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
