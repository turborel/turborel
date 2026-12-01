//! \[DESIGN\] Rows given by column go straight to a group (RULES.md D1148).
//! An execution of a copy's INSERT given its rows by column as text
//! (`Session::execute_prepared_lanes`) parses each column straight into
//! its type (`storage/lanes/parse.rs`). The storage writes the group of
//! them from each column's records, and no row of values is made. This is
//! done where nothing the rows need is given a row alone, so when each of
//! these holds.
//!
//! * The INSERT is into a base table, through no view WITH CHECK OPTION,
//!   of no identity, generated or self-referencing column.
//! * Its rows are checked as they go in (`rows_checked_by_column`). No
//!   trigger, no deferred constraint and no assertion reads the table.
//! * The table qualifies for extents (D1147), or is of keys and indexes
//!   (D1235, `bulk/keyed.rs`), and its load writes groups.
//! * Every column is of a type a record holds plainly. That is no large
//!   object, and no user-defined or extension type.
//! * The rows hold its NOT NULL constraints and CHECKs, each checked by
//!   the columns it reads alone. They hold its foreign keys, each distinct
//!   key looked up once.
//!
//! Each column the INSERT gives no value takes its default, the same for
//! each row, as the statement found it. Else, or if a cell is not a value
//! of its column's type, the rows go in as rows. Each cell is then cast as
//! a value given is, which tells what fails and where.

use super::Target;
use super::bulk::keyed::decoded_row;
use crate::db::{Session, State, StatementContext};
use crate::error::{Code, Result, SqlError};
use crate::params::{Gift, Given, Load, conformed_row};
use crate::storage::Row;
use crate::storage::lanes::{Lane, Lanes, Records, parse, set_null};
use crate::sync::lock;
use crate::value::{DataType, Value, assign};

#[cfg(test)]
thread_local! {
    /// The executions this thread put in by column, for its tests.
    pub(in crate::db::write) static BY_COLUMN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Session {
    /// \[DESIGN\] RULES.md D1148. Inserts the rows `given` holds by column,
    /// if it holds them so, into `target` as one group straight from their
    /// columns, if they may go so. It returns how many. It returns none if
    /// they go in as rows, and leaves `given` as it was.
    ///
    /// # Errors
    ///
    /// As a column's parse, `hold_back`, `State::insert_records`, the
    /// load's end and the statement's end fail.
    pub(super) fn insert_lanes(
        &self,
        cx: StatementContext<'_>,
        target: &Target,
        given: &Given,
        load: Option<Load>,
    ) -> Result<Option<usize>> {
        let StatementContext { st, tx } = cx;
        let mut held = lock(given)?;
        let Some(Gift::Lanes(lanes, types)) = held.as_ref() else { return Ok(None) };
        let mut effects = self.effects(st);
        if !plain(st, target)? || lanes.rows == 0 {
            return Ok(None);
        }
        let Some(mut checked) = st.rows_checked_by_column(target.name(), &effects) else { return Ok(None) };
        let mut together = st.together(target.name())?;
        if !together.by_column(&target.desc) {
            return Ok(None);
        }
        let columns = records_of(target, (lanes, types))?;
        if !checked.hold_by_column((st, tx), &columns)? {
            return Ok(None);
        }
        self.settle_cursors(st, target.name());
        super::bulk::load::hold_back(st, tx, &mut together)?;
        // [DESIGN] RULES.md D1482. The records are admitted before they go to the table.
        st.admit_written(tx, columns.iter().map(|c| u64::try_from(c.bytes.len()).unwrap_or(u64::MAX)).fold(0, u64::saturating_add))?;
        let Some(gone) = st.insert_records(tx, &together, &columns)? else { return Ok(None) };
        held.take();
        drop(held);
        // [DESIGN] RULES.md D1235. A row not alone under a unique key is checked at the statement's end.
        for (n, (&id, &alone)) in gone.ids.iter().zip(&gone.alone).enumerate() {
            if checked.needs_note(alone) {
                effects.inserted(target.name(), id, &decoded_row(&target.desc, &columns, n)?)?;
            }
        }
        #[cfg(test)]
        BY_COLUMN.with(|n| n.set(n.get().saturating_add(1)));
        super::bulk::load::end(st, tx, load)?;
        st.end_statement(tx, effects)?;
        Ok(Some(gone.ids.len()))
    }
}

/// Whether the rows of an INSERT into `target` may go in by column. They
/// may if it is into a base table whose rows go in together, through no
/// view WITH CHECK OPTION. No column may be one a row is given a value of,
/// and each must be of a type a record holds plainly.
fn plain(st: &State, target: &Target) -> Result<bool> {
    let generated = target.generating.columns().next().is_some() || target.generating.drawn_identity().is_some();
    if generated || !target.checks().is_empty() || !st.inserts_together(target.name())? {
        return Ok(false);
    }
    Ok(target.desc.columns.iter().all(|c| plain_type(&c.data_type)))
}

/// Whether a value of `t` is held plainly in a record. A number, a
/// character string, a date, a time, a timestamp or a truth value is.
fn plain_type(t: &DataType) -> bool {
    matches!(
        t,
        DataType::Exact { .. }
            | DataType::Approximate { .. }
            | DataType::Character { .. }
            | DataType::Varying { .. }
            | DataType::Date
            | DataType::Time { .. }
            | DataType::Timestamp { .. }
            | DataType::Boolean
    )
}

/// The records of each column of the table of `target`, in order. For an
/// object column they are its lane parsed into its type. Its parameter's
/// type of `types` comes first, as a value given is cast. For any other
/// column they are its default, the same for each row.
///
/// # Errors
///
/// As `parse`, `parsed` and `repeated` fail.
fn records_of(target: &Target, (lanes, types): (&Lanes, &[DataType])) -> Result<Vec<Records>> {
    let mut columns = Vec::with_capacity(target.desc.columns.len());
    for (at, column) in target.desc.columns.iter().enumerate() {
        let given = target.object().iter().position(|&c| c == at).and_then(|i| Some((lanes.columns.get(i)?, types.get(i)?)));
        let records = match given {
            Some((lane, param)) => {
                if *param == column.data_type {
                    parse(param, lane, lanes.rows)?
                } else {
                    parsed((param, &column.data_type), lane, lanes.rows)?
                }
            }
            None => repeated(&column.data_type, target.defaults.get(at).unwrap_or(&Value::Null), lanes.rows)?,
        };
        columns.push(records);
    }
    Ok(columns)
}

/// The records of the `rows` cells of `lane`, each cast to `param`, as a
/// value given is, then assigned to `column`, as INSERT assigns. This is
/// for a parameter of a type other than its column's, which `parse` does
/// not take.
///
/// # Errors
///
/// As `Lane::check`, `Lane::cell`, `conformed_row`, `assign` and
/// `DataType::encode_record` fail; -900 if the column is too large for one
/// group.
fn parsed((param, column): (&DataType, &DataType), lane: &Lane, rows: usize) -> Result<Records> {
    lane.check(rows)?;
    let mut records = Records { nulls: lane.nulls.clone(), ..Records::default() };
    for n in 0..rows {
        if let Some(text) = lane.cell(n)? {
            let given: Row = vec![Value::Char(text.to_owned().into())];
            let value = conformed_row(given, std::slice::from_ref(param))?.pop().unwrap_or(Value::Null);
            let value = assign(value, column, "ISO/IEC 9075:1992 §13.8 GR4b iii")?;
            if value.is_null() {
                set_null(&mut records.nulls, n);
            } else {
                // Written in place, so no cell's bytes are allocated apart.
                column.kind().encode_record_into(&value, column, &mut records.bytes)?;
            }
        }
        records.ends.push(u32::try_from(records.bytes.len()).map_err(|_| too_large())?);
    }
    Ok(records)
}

/// `rows` records of `value`, of type `t`.
///
/// # Errors
///
/// As `DataType::encode_record` fails; -900 if the column is too large for
/// one group.
fn repeated(t: &DataType, value: &Value, rows: usize) -> Result<Records> {
    let mut records = Records { nulls: vec![0; rows.div_ceil(8)], ..Records::default() };
    if value.is_null() {
        for n in 0..rows {
            set_null(&mut records.nulls, n);
        }
        records.ends = vec![0; rows];
        return Ok(records);
    }
    let one = t.encode_record(value)?;
    records.bytes.reserve(one.len().saturating_mul(rows));
    for _ in 0..rows {
        records.bytes.extend_from_slice(&one);
        records.ends.push(u32::try_from(records.bytes.len()).map_err(|_| too_large())?);
    }
    Ok(records)
}

/// The failure of a column whose records pass the offsets of one group.
fn too_large() -> SqlError {
    SqlError::new(Code::Unsupported, "[DESIGN] a load's column is too large for one group")
}

#[cfg(test)]
mod tests;
