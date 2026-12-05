//! \[EXTENSION\] An unnamed cursor made scrollable [ISO/IEC 9075:1992 §13.1,
//! §13.3], as a read-only SCROLL cursor of a program is (`db/scroll.rs`).
//! Its rows are read from the cursor as a FETCH reaches them and kept, up
//! to `settings::held_bytes` and the rest spilled (`exec/held.rs`, RULES.md
//! D38), so a FETCH may move back. A FETCH moves it as `db/position.rs`
//! says. The native protocol's `scroll` capability opens a prepared
//! query's cursor so (RULES.md D3533).

use super::Cursor;
use crate::binder::OutColumn;
use crate::db::position::{Move, Places, Position, Slot, fetch};
use crate::db::{Session, api};
use crate::error::{Code, Result, fail};
use crate::exec::HeldRows;
use crate::storage::Row;

/// [ISO/IEC 9075:1992 §13.3] `<fetch orientation>`, where a FETCH of a
/// scrollable cursor moves it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Orientation {
    /// NEXT, the row after.
    #[default]
    Next,
    /// PRIOR, the row before.
    Prior,
    /// FIRST, the first row.
    First,
    /// LAST, the last row.
    Last,
    /// ABSOLUTE J, the J-th row, counted from the last if J is negative.
    Absolute(i64),
    /// RELATIVE J, J rows on, or back if J is negative.
    Relative(i64),
}

impl Orientation {
    /// The move it makes.
    fn moved(self) -> Move {
        match self {
            Orientation::Next => Move::Next,
            Orientation::Prior => Move::Prior,
            Orientation::First => Move::First,
            Orientation::Last => Move::Last,
            Orientation::Absolute(j) => Move::Absolute(i128::from(j)),
            Orientation::Relative(j) => Move::Relative(i128::from(j)),
        }
    }
}

/// \[EXTENSION\] A read-only cursor that FETCH moves by any orientation
/// [ISO/IEC 9075:1992 §13.1, §13.3 GR2–GR5]. It is opened before its
/// first row, and stays open past its last, until it is dropped or its
/// transaction ends (RULES.md D3533).
pub struct Scrolled {
    cursor: Cursor,
    rows: HeldRows<Row>,
    /// Every row of the cursor is read.
    done: bool,
    at: Position,
}

impl Session {
    /// \[EXTENSION\] `cursor`, an unnamed cursor of this session just
    /// opened, made scrollable (RULES.md D3533). Its rows are kept as they
    /// are read, as the session's work area holds them.
    ///
    /// # Errors
    ///
    /// SQLCODE -917 if the database is retired, so its work area is no
    /// more.
    pub fn scrollable(&self, cursor: Cursor) -> Result<Scrolled> {
        let space = self.current_state()?.list_space();
        Ok(Scrolled { cursor, rows: HeldRows::new(space), done: false, at: Position::Before(0) })
    }
}

impl Scrolled {
    /// The columns of its rows.
    pub fn columns(&self) -> &[OutColumn] {
        &self.cursor.columns
    }

    /// Whether its transaction ended, which closed it (RULES.md D3680).
    pub fn ended(&self) -> bool {
        self.cursor.ended()
    }

    /// [ISO/IEC 9075:1992 §13.3] FETCH, moving as `to` says. It gives the
    /// row it is then on, or none for no data, before the first row or
    /// after the last \[GR5b\].
    ///
    /// # Errors
    ///
    /// SQLCODE -501 if its transaction has ended. Reading a row failed,
    /// and the cursor stays where it was \[GR7\].
    pub fn fetch(&mut self, to: Orientation) -> Result<Option<Row>> {
        if self.cursor.ended() {
            return fail(Code::Cursor, "[X3.135-1986 §8.2 GR2, §8.9 GR2] the cursor was closed when its transaction ended");
        }
        let from = self.at;
        let (at, row) = fetch(self, from, to.moved())?;
        self.at = at;
        Ok(row)
    }

    /// Reads rows until the one at place `i` is read, or every one is.
    fn read_to(&mut self, i: usize) -> Result<()> {
        while self.rows.len() <= i && !self.done {
            match self.cursor.fetch()? {
                Some(row) => self.rows.push(row)?,
                None => self.done = true,
            }
        }
        Ok(())
    }
}

impl Places for Scrolled {
    fn at(&mut self, i: usize) -> Result<Slot> {
        self.read_to(i)?;
        Ok(if i < self.rows.len() { Slot::Row } else { Slot::End })
    }
    fn row(&mut self, i: usize) -> Result<Row> {
        self.rows.get(i)?.ok_or_else(|| api(format!("[DESIGN] a cursor has no row {i}")))
    }
    fn count(&mut self) -> Result<usize> {
        self.read_to(usize::MAX)?;
        Ok(self.rows.len())
    }
}

// Unit tests of a scrollable cursor's every orientation (RULES.md
// R-TEST-1).
#[cfg(test)]
mod tests;
