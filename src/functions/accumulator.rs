//! The running state of a set function over one group (`Accumulator`).
//! It is given its argument's values one at a time or as vectors (RULES.md
//! D31). Its state is written and merged where a grouping spills (D38, D53).

use crate::error::{Code, Result, fail};
use crate::kernels::Kernels;
use crate::storage::{Floats, Ints, Texts};
use crate::value::Value;

/// The running state of a set function over one group.
pub trait Accumulator {
    /// Called once per value of the argument set S (never null).
    /// For COUNT(*), called once per row with a null placeholder.
    ///
    /// # Errors
    ///
    /// The value cannot be taken in. The built-in SUM and AVG raise here
    /// only of a sum 128 bits cannot hold, which is a limit. A result out of
    /// range is raised by `finish` [ISO/IEC 9075:1992 §6.5 GR2b iv], so
    /// whether it is does not depend on the order of the values (RULES.md
    /// D15).
    fn update(&mut self, v: &Value) -> Result<()>;
    /// \[DESIGN\] Called with a vector of the argument's values (RULES.md
    /// D31). Each of those at `rows`, or of all, not null is taken as
    /// `update` takes it. By default `update` of each.
    ///
    /// # Errors
    ///
    /// As `update`.
    fn update_many(&mut self, values: &[Value], rows: Option<&[u32]>) -> Result<()> {
        match rows {
            Some(rows) => rows
                .iter()
                .filter_map(|&r| values.get(crate::storage::mask::index(r)))
                .filter(|v| !v.is_null())
                .try_for_each(|v| self.update(v)),
            None => values.iter().filter(|v| !v.is_null()).try_for_each(|v| self.update(v)),
        }
    }
    /// \[DESIGN\] Called with a vector of exact numbers as integers
    /// (`Ints`, RULES.md D31). Those at `rows`, or all, nulls left out, are
    /// taken as `update_many` takes them, on the vector kernels `kernels`
    /// where it runs any (RULES.md D570). By default `update_many` of their
    /// values.
    ///
    /// # Errors
    ///
    /// As `update`.
    fn update_ints(&mut self, ints: &Ints, rows: Option<&[u32]>, _kernels: &dyn Kernels) -> Result<()> {
        self.update_many(ints.values(), rows)
    }
    /// \[DESIGN\] Called with a vector of approximate numbers (`Floats`,
    /// RULES.md D31), as `update_many` is. By default `update_many` of their
    /// values.
    ///
    /// # Errors
    ///
    /// As `update`.
    fn update_floats(&mut self, floats: &Floats, rows: Option<&[u32]>) -> Result<()> {
        self.update_many(floats.values(), rows)
    }
    /// \[DESIGN\] Called with a vector of character strings as their text
    /// (`Texts`, RULES.md D31), as `update_many` is. By default `update_many`
    /// of their values.
    ///
    /// # Errors
    ///
    /// As `update`.
    fn update_texts(&mut self, texts: &Texts, rows: Option<&[u32]>) -> Result<()> {
        self.update_many(texts.values(), rows)
    }
    /// \[DESIGN\] For COUNT(*), called once for `rows` rows, as `update`
    /// is once a row. By default `update` of a null placeholder for each.
    ///
    /// # Errors
    ///
    /// As `update`.
    fn update_rows(&mut self, rows: usize) -> Result<()> {
        (0..rows).try_for_each(|_| self.update(&Value::Null))
    }
    /// \[DESIGN\] (RULES.md D4020) Takes in `values` values, none null,
    /// whose sum, as `update` adds them, is `total`, as if it had been
    /// given them. A group's summary gives SUM and AVG so the sum of its
    /// column, none of its values read. By default it raises, as only those
    /// two are given sums.
    ///
    /// # Errors
    ///
    /// As `update`, and by default SQLCODE -910.
    fn update_summed(&mut self, _total: &Value, _values: usize) -> Result<()> {
        fail(Code::Api, "[DESIGN] a set function given a sum that takes none")
    }
    /// \[DESIGN\] Appends its state so far to `out`, as bytes `merge` takes
    /// in another accumulator of its function and result type (RULES.md
    /// D38, D53). A grouping past its work area then writes groups partly
    /// made, not their rows. It says whether it has one. By default it has
    /// none and writes nothing. Its rows are then written, so it is given
    /// them all.
    fn write_state(&self, _out: &mut Vec<u8>) -> bool {
        false
    }
    /// \[DESIGN\] Takes in `state`, as `write_state` wrote it of an accumulator
    /// of its function and result type given the values after those it
    /// was given, and before any it is given next. It is as if it had been
    /// given them. It judges no result, because `finish` does.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if `state` is not one it writes. By default it always
    /// raises so, as it writes none.
    fn merge(&mut self, _state: &[u8]) -> Result<()> {
        fail(Code::Corrupt, "[DESIGN] a set function's state that it never writes")
    }
    /// The result for the values seen so far, possibly none.
    ///
    /// # Errors
    ///
    /// The result cannot be computed or is out of range.
    fn finish(&self) -> Result<Value>;
    /// \[DESIGN\] The result, as `finish` gives it, of an accumulator
    /// finished once and dropped, as a group's is. One that holds what it
    /// gives may move it out, not clone it. By default `finish`.
    ///
    /// # Errors
    ///
    /// As `finish`.
    fn into_value(self: Box<Self>) -> Result<Value> {
        self.finish()
    }
    /// \[DESIGN\] (RULES.md D1201) Whether all it keeps is the first
    /// value given, a row of one column, a null in it too, as the value
    /// of a group-invariant column is kept (`functions/any_value.rs`), so
    /// a grouping may keep a value a group read of the column in place.
    /// No by default.
    fn keeps_first(&self) -> bool {
        false
    }
    /// \[DESIGN\] (RULES.md D1290) The order it compares character
    /// strings in, if all it keeps is the best of the strings given, by
    /// an order of their text alone, and it writes that string as its
    /// state. So a grouping may keep a string a group, each candidate
    /// compared where it lies. None by default.
    fn text_order(&self) -> Option<super::TextOrder> {
        None
    }
}
