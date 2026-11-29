//! \[DESIGN\] Rows read a batch at a time (`TableStorage::scan_batches`,
//! RULES.md D31, D354). Each column asked for is a vector of its values, all
//! of one length, so work over many rows needs no row made for each.
//! A vector holds values, or the form a store keeps them in (`Column`), with
//! the nulls beside them as a bitmap. Exact numbers are integers, approximate
//! numbers are `f64`s, and texts lie in one buffer with where each ends.
//! Work that reads that form reads no value made. Any other work reads them
//! as values, made the first time it asks.

pub mod bound;
mod coded;
mod gathered;
mod held;
mod joined;
mod kinds;
mod late;
pub mod listed;
pub mod mask;
mod runs;
pub mod sel;
mod vetted;

use std::sync::{Arc, OnceLock};

pub use self::coded::dictionaries;
pub use self::gathered::{NO_ROW, Picks};
pub use self::kinds::{Bools, Datetimes};
pub use self::late::{Late, LateSource};
pub use self::mask::Mask;
pub use self::sel::Sel;
pub use self::vetted::{VETTED_PLACES, Vetted, VettedBatches, unvetted};
use super::{Conjunction, Row, Rows, TableStorage};
use crate::error::Result;
use crate::txn::TxId;
use crate::value::{Datetime, Decimal, Value};

/// \[DESIGN\] The most rows of a batch, which is the length of a vector.
pub const BATCH_ROWS: usize = 2048;

/// \[DESIGN\] The rows of the first batch of a scan whose rows are made
/// one by one. Each next batch is twice the last, up to `BATCH_ROWS`
/// (`Ramp`). So a cursor that fetches a row or two reads few more, and a
/// scan read whole soon reads full batches.
pub const FIRST_BATCH_ROWS: usize = 16;

/// \[DESIGN\] How many rows each batch of a scan holds, from
/// `FIRST_BATCH_ROWS`, twice as many each batch, up to `BATCH_ROWS`.
#[derive(Debug, Clone, Copy)]
pub struct Ramp(usize);

impl Default for Ramp {
    fn default() -> Ramp {
        Ramp(FIRST_BATCH_ROWS)
    }
}

impl Ramp {
    /// Every batch of `BATCH_ROWS` rows, as of a morsel, which is read whole.
    pub fn whole() -> Ramp {
        Ramp(BATCH_ROWS)
    }

    /// The rows of the next batch.
    pub fn next_rows(&mut self) -> usize {
        let rows = self.0;
        self.0 = self.0.saturating_mul(2).min(BATCH_ROWS);
        rows
    }
}

/// \[DESIGN\] Rows of a scan, by column. It holds the values of each column
/// asked for, in the order asked, a vector of `rows` of them.
#[derive(Debug, Default)]
pub struct Batch {
    /// Each column's values.
    pub columns: Vec<Column>,
    /// How many rows.
    pub rows: usize,
}

/// \[DESIGN\] A column's values in a batch.
#[derive(Debug, Clone)]
pub enum Column {
    /// The values.
    Values(Vec<Value>),
    /// Exact numbers, as integers.
    Ints(Ints),
    /// Approximate numbers, as `f64`s.
    Floats(Floats),
    /// Character strings, as their text.
    Texts(Texts),
    /// [ISO/IEC 9075:1992 §4.5.1] Datetimes of one type, as their
    /// microseconds in UTC, which compare as the values do.
    Datetimes(Datetimes),
    /// [ISO/IEC 9075-2:2023 §4.6] Truth values, a bit each.
    Bools(Bools),
    /// Nulls, as many as it says, none held. A column a projection names
    /// that its input does not read is so.
    Nulls(Nulls),
    /// A column store's frozen values not yet decoded (RULES.md D361),
    /// decoded as an operator reads them (`Batch::resolve`).
    Late(Late),
}

/// \[DESIGN\] A vector of nulls, none held. Its values are made only if
/// they are asked for as values.
#[derive(Debug, Clone, Default)]
pub struct Nulls {
    /// How many.
    pub rows: usize,
    made: OnceLock<Vec<Value>>,
}

impl Nulls {
    /// `rows` nulls.
    pub fn new(rows: usize) -> Nulls {
        Nulls { rows, made: OnceLock::new() }
    }

    /// Its values, made the first time they are asked for.
    pub fn values(&self) -> &[Value] {
        self.made.get_or_init(|| vec![Value::Null; self.rows])
    }
}

/// \[DESIGN\] Character strings as read. A VARCHAR column's are as written,
/// and a CHARACTER one's padded to its length, as its values are and as LIKE
/// sees them. Their text lies in one buffer, with where each ends in it. Of
/// a store's run that shares entries, each row holds its entry instead
/// (`Coded`), so a condition is judged once of each entry, not of each row.
#[derive(Debug, Clone, Default)]
pub struct Texts {
    /// Every row's text, one after another. A null's is empty.
    pub text: String,
    /// Where each row's text ends in `text`.
    pub ends: Vec<usize>,
    /// Which rows are null, if any is.
    pub nulls: Option<Mask>,
    /// Each row's entry, and the entries, if the rows are a store's
    /// entries. `text` and `ends` are then empty.
    pub coded: Option<Box<Coded>>,
    /// The values, made the first time they are asked for.
    made: OnceLock<Vec<Value>>,
}

/// \[DESIGN\] (RULES.md D1316) Character strings as a store's entries. Each
/// row holds its entry's place among `entries`. The entries are each
/// dictionary's, and the rows of chunks that share none, one after another.
#[derive(Debug, Clone, Default)]
pub struct Coded {
    /// Each row's entry. A null's is 0.
    pub codes: Vec<u32>,
    /// The entries, shared by every batch gathered of them.
    pub entries: Arc<Texts>,
}

impl Texts {
    /// The texts of `text` ending at `ends`, null where `nulls` says.
    pub fn new(text: String, ends: Vec<usize>, nulls: Option<Mask>) -> Texts {
        Texts { text, ends, nulls, coded: None, made: OnceLock::new() }
    }

    /// The texts of `coded`'s entries, each row's as its code says, null
    /// where `nulls` says.
    pub fn coded(coded: Coded, nulls: Option<Mask>) -> Texts {
        Texts { text: String::new(), ends: Vec::new(), nulls, coded: Some(Box::new(coded)), made: OnceLock::new() }
    }

    /// Whether row `n`'s is null.
    pub fn is_null(&self, n: usize) -> bool {
        self.nulls.as_ref().is_some_and(|nulls| nulls.get(n))
    }

    /// Row `n`'s text. None if it is null or past the end.
    pub fn get(&self, n: usize) -> Option<&str> {
        if self.is_null(n) {
            return None;
        }
        if let Some(coded) = &self.coded {
            return coded.entries.get(usize::try_from(*coded.codes.get(n)?).ok()?);
        }
        let from = n.checked_sub(1).map_or(Some(0), |p| self.ends.get(p).copied())?;
        self.text.get(from..*self.ends.get(n)?)
    }

    /// How many rows.
    pub fn len(&self) -> usize {
        self.coded.as_ref().map_or(self.ends.len(), |coded| coded.codes.len())
    }

    /// Whether it has no rows.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The values, made the first time they are asked for.
    pub fn values(&self) -> &[Value] {
        self.made.get_or_init(|| (0..self.len()).map(|n| self.get(n).map_or(Value::Null, |s| Value::Char(s.into()))).collect())
    }

    /// Its values, owned.
    fn into_values(self) -> Vec<Value> {
        self.values();
        self.made.into_inner().unwrap_or_default()
    }
}

/// \[DESIGN\] Exact numbers of one scale, each its units at that scale
/// [X3.135-1986 §4.2.2]. It is a column of an exact numeric type, as a
/// store keeps it.
#[derive(Debug, Clone)]
pub struct Ints {
    /// Each row's units. A null's has no meaning, as a store gives there
    /// what its chunk's encoding holds, so nothing reads one without its
    /// nulls (RULES.md D1289).
    pub units: Vec<i64>,
    /// The digits of each after the decimal point.
    pub scale: u32,
    /// Which rows are null, if any is.
    pub nulls: Option<Mask>,
    /// Where each run of one unit ends, if a store read them as runs
    /// (`with_runs`).
    runs: Option<Vec<usize>>,
    /// The values, made the first time they are asked for.
    made: OnceLock<Vec<Value>>,
}

impl Ints {
    /// Exact numbers of `scale`, each of `units`, null where `nulls` says.
    pub fn new(units: Vec<i64>, scale: u32, nulls: Option<Mask>) -> Ints {
        Ints { units, scale, nulls, runs: None, made: OnceLock::new() }
    }

    /// \[DESIGN\] (RULES.md D31, D1084) These, known to be runs of one unit
    /// ending at `ends`. Each end is greater than the last, and the last is
    /// their count. A null counts among a run of its unit too. Work over them
    /// is then done once a run (`runs_of`), the nulls left out. The runs are
    /// kept only if `ends` are so.
    #[must_use]
    pub fn with_runs(mut self, ends: Vec<usize>) -> Ints {
        let whole = ends.last() == Some(&self.units.len()) && ends.windows(2).all(|w| w.first() < w.last());
        if whole {
            self.runs = Some(ends);
        }
        self
    }

    /// Of these as runs (`with_runs`), each run's unit and the rows of
    /// `rows` in it, nulls among them, if `rows` are in increasing order.
    /// None if not, or if these are not known as runs.
    pub fn runs_of<'r>(&'r self, rows: &'r [u32]) -> Option<impl Iterator<Item = (i64, &'r [u32])> + 'r> {
        let ends = self.runs.as_deref()?;
        if !rows.is_sorted() {
            return None;
        }
        let (mut rest, mut start) = (rows, 0);
        Some(ends.iter().map(move |&end| {
            let (these, after) = rest.split_at(rest.partition_point(|&r| mask::index(r) < end));
            let unit = self.units.get(start).copied().unwrap_or(0);
            (rest, start) = (after, end);
            (unit, these)
        }))
    }

    /// Where each of its runs ends (`with_runs`), if it is known as runs
    /// and none is null. Each row of a run then holds that run's unit.
    pub fn runs(&self) -> Option<&[usize]> {
        self.runs.as_deref().filter(|_| self.nulls.is_none())
    }

    /// How many of `rows`, or of all, are not null.
    pub fn held(&self, rows: Option<&[u32]>) -> usize {
        let all = sel::kept_count(rows, self.units.len());
        match (&self.nulls, rows) {
            (None, _) => all,
            (Some(nulls), None) => all.saturating_sub(nulls.count()),
            (Some(_), Some(rows)) => rows.iter().filter(|&&n| !self.is_null(mask::index(n))).count(),
        }
    }

    /// Of these as runs (`with_runs`), each run's unit and how many of its
    /// rows are not null. None if these are not known as runs.
    pub fn run_lengths(&self) -> Option<impl Iterator<Item = (i64, usize)> + '_> {
        let ends = self.runs.as_deref()?;
        let mut start = 0;
        Some(ends.iter().map(move |&end| {
            let unit = self.units.get(start).copied().unwrap_or(0);
            let held = match &self.nulls {
                Some(nulls) => (start..end).filter(|&n| !nulls.get(n)).count(),
                None => end.saturating_sub(start),
            };
            start = end;
            (unit, held)
        }))
    }

    /// Whether row `n`'s is null.
    pub fn is_null(&self, n: usize) -> bool {
        self.nulls.as_ref().is_some_and(|nulls| nulls.get(n))
    }

    /// The values, made the first time they are asked for.
    pub fn values(&self) -> &[Value] {
        self.made.get_or_init(|| {
            (0..self.units.len())
                .map(|n| {
                    if self.is_null(n) {
                        Value::Null
                    } else {
                        Value::Exact(Decimal::new(i128::from(self.units.get(n).copied().unwrap_or(0)), self.scale))
                    }
                })
                .collect()
        })
    }
}

/// \[DESIGN\] Approximate numbers [X3.135-1986 §4.2.2]. It is a column of
/// an approximate numeric type, as a store keeps it.
#[derive(Debug, Clone, Default)]
pub struct Floats {
    /// Each row's number. A null's has no meaning, as of `Ints::units`.
    pub numbers: Vec<f64>,
    /// Which rows are null, if any is.
    pub nulls: Option<Mask>,
    /// The values, made the first time they are asked for.
    made: OnceLock<Vec<Value>>,
}

impl Floats {
    /// The approximate numbers `numbers`, null where `nulls` says.
    pub fn new(numbers: Vec<f64>, nulls: Option<Mask>) -> Floats {
        Floats { numbers, nulls, made: OnceLock::new() }
    }

    /// Whether row `n`'s is null.
    pub fn is_null(&self, n: usize) -> bool {
        self.nulls.as_ref().is_some_and(|nulls| nulls.get(n))
    }

    /// Row `n`'s number. None if it is null or past the end.
    pub fn get(&self, n: usize) -> Option<f64> {
        self.numbers.get(n).copied().filter(|_| !self.is_null(n))
    }

    /// The values, made the first time they are asked for.
    pub fn values(&self) -> &[Value] {
        self.made.get_or_init(|| (0..self.numbers.len()).map(|n| self.get(n).map_or(Value::Null, Value::Approx)).collect())
    }

    /// Its values, owned.
    fn into_values(self) -> Vec<Value> {
        self.values();
        self.made.into_inner().unwrap_or_default()
    }
}

impl Column {
    /// Its values, made the first time they are asked for if it is not a
    /// vector of values.
    pub fn values(&self) -> &[Value] {
        match self {
            Column::Values(values) => values,
            Column::Ints(ints) => ints.values(),
            Column::Floats(floats) => floats.values(),
            Column::Texts(texts) => texts.values(),
            Column::Datetimes(datetimes) => datetimes.values(),
            Column::Bools(bools) => bools.values(),
            Column::Nulls(nulls) => nulls.values(),
            Column::Late(late) => late.values(),
        }
    }

    /// Its values, to change. A column of any other form makes its values
    /// and becomes a column of values.
    pub fn values_mut(&mut self) -> &mut Vec<Value> {
        match self {
            Column::Values(values) => values,
            Column::Ints(ints) => {
                let made = std::mem::take(ints).into_values();
                *self = Column::Values(made);
                self.values_mut()
            }
            Column::Floats(floats) => {
                let made = std::mem::take(floats).into_values();
                *self = Column::Values(made);
                self.values_mut()
            }
            Column::Texts(texts) => {
                let made = std::mem::take(texts).into_values();
                *self = Column::Values(made);
                self.values_mut()
            }
            Column::Datetimes(datetimes) => {
                let made = std::mem::take(datetimes).into_values();
                *self = Column::Values(made);
                self.values_mut()
            }
            Column::Bools(bools) => {
                let made = std::mem::take(bools).into_values();
                *self = Column::Values(made);
                self.values_mut()
            }
            Column::Nulls(nulls) => {
                *self = Column::Values(vec![Value::Null; nulls.rows]);
                self.values_mut()
            }
            Column::Late(late) => {
                *self = Column::Values(late.values().to_vec());
                self.values_mut()
            }
        }
    }

    /// Its values, owned.
    pub fn into_values(self) -> Vec<Value> {
        match self {
            Column::Values(values) => values,
            Column::Ints(ints) => ints.into_values(),
            Column::Floats(floats) => floats.into_values(),
            Column::Texts(texts) => texts.into_values(),
            Column::Datetimes(datetimes) => datetimes.into_values(),
            Column::Bools(bools) => bools.into_values(),
            Column::Nulls(nulls) => vec![Value::Null; nulls.rows],
            Column::Late(late) => late.values().to_vec(),
        }
    }
}

impl Default for Ints {
    fn default() -> Ints {
        Ints::new(Vec::new(), 0, None)
    }
}

impl Ints {
    /// Its values, owned.
    fn into_values(self) -> Vec<Value> {
        self.values();
        self.made.into_inner().unwrap_or_default()
    }
}

impl Default for Column {
    fn default() -> Column {
        Column::Values(Vec::new())
    }
}

impl From<Vec<Value>> for Column {
    fn from(values: Vec<Value>) -> Column {
        Column::Values(values)
    }
}

impl Batch {
    /// A batch of no rows of `columns` columns, with room made for a whole one.
    pub fn empty(columns: usize) -> Batch {
        Batch { columns: (0..columns).map(|_| Column::Values(Vec::with_capacity(BATCH_ROWS))).collect(), rows: 0 }
    }

    /// The values of column `at`. None if it has none.
    pub fn values(&self, at: usize) -> &[Value] {
        self.columns.get(at).map_or(&[][..], Column::values)
    }

    /// The value of column `at` of row `r`, if there is one.
    pub fn value(&self, at: usize, r: usize) -> Option<&Value> {
        self.values(at).get(r)
    }

    /// Adds `row`'s values of `columns`, as a table's row holds them.
    pub fn push(&mut self, row: &Row, columns: &[usize]) {
        for (vector, &c) in self.columns.iter_mut().zip(columns) {
            vector.values_mut().push(row.get(c).cloned().unwrap_or(Value::Null));
        }
        self.rows = self.rows.saturating_add(1);
    }
}

/// \[DESIGN\] One value of a batch, read in place. A vector of values gives
/// the value, one of integers its units and scale, one of approximate
/// numbers its number, and one of texts its text. A null is a null.
#[derive(Debug, Clone, Copy)]
pub enum Cell<'b> {
    /// A value of a vector of values.
    Value(&'b Value),
    /// An exact number's units, and its scale.
    Exact(i64, u32),
    /// An approximate number.
    Approx(f64),
    /// A character string's text.
    Text(&'b str),
    /// A datetime.
    Datetime(Datetime),
    /// A truth value, True or False.
    Bool(bool),
    /// A null of a vector not of values, or a place past the end of a
    /// vector.
    Null,
}

impl Cell<'_> {
    /// Whether it is null.
    pub fn is_null(&self) -> bool {
        match self {
            Cell::Value(v) => v.is_null(),
            Cell::Exact(..) | Cell::Approx(_) | Cell::Text(_) | Cell::Datetime(_) | Cell::Bool(_) => false,
            Cell::Null => true,
        }
    }

    /// Its value, made.
    pub fn to_value(&self) -> Value {
        match self {
            Cell::Value(v) => (*v).clone(),
            Cell::Exact(units, scale) => Value::Exact(Decimal::new(i128::from(*units), *scale)),
            Cell::Approx(f) => Value::Approx(*f),
            Cell::Text(text) => Value::Char((*text).into()),
            Cell::Datetime(d) => Value::Datetime(*d),
            Cell::Bool(b) => Value::Bool(*b),
            Cell::Null => Value::Null,
        }
    }
}

impl Batch {
    /// The value of column `at` of row `r`, read in place. No value is made
    /// of a vector not of values. A late column is decoded first.
    pub fn cell(&self, at: usize, r: usize) -> Cell<'_> {
        match self.columns.get(at) {
            Some(Column::Late(late)) => late.made().map_or(Cell::Null, |made| cell_of(made, r)),
            Some(column) => cell_of(column, r),
            None => Cell::Null,
        }
    }
}

/// The value of row `r` of `column`, read in place. A late column not
/// decoded gives a null, so `Batch::cell` decodes it first.
fn cell_of(column: &Column, r: usize) -> Cell<'_> {
    match column {
        Column::Values(values) => values.get(r).map_or(Cell::Null, Cell::Value),
        Column::Ints(ints) => ints.units.get(r).filter(|_| !ints.is_null(r)).map_or(Cell::Null, |&u| Cell::Exact(u, ints.scale)),
        Column::Floats(floats) => floats.get(r).map_or(Cell::Null, Cell::Approx),
        Column::Texts(texts) => texts.get(r).map_or(Cell::Null, Cell::Text),
        Column::Datetimes(datetimes) => datetimes.get(r).map_or(Cell::Null, Cell::Datetime),
        Column::Bools(bools) => bools.get(r).map_or(Cell::Null, Cell::Bool),
        Column::Nulls(_) | Column::Late(_) => Cell::Null,
    }
}

/// \[DESIGN\] Batches of a scan's rows.
pub type Batches = Box<dyn Iterator<Item = Result<Batch>> + Send>;

/// `TableStorage::scan_batches`'s default. It gives the rows of `table`
/// that `scan_where` gives `tx`, or `scan` with no `conditions`, by batch,
/// of their values of `columns`.
pub(super) fn scanned<T: TableStorage + ?Sized>(table: Arc<T>, tx: TxId, columns: &[usize], conditions: Option<&Conjunction>) -> Batches {
    let rows = match conditions {
        Some(c) => table.scan_where(tx, columns, c),
        None => table.scan(tx, columns),
    };
    batches_of(rows, columns)
}

/// `rows`, by batch, of their values of `columns`.
pub fn batches_of(rows: Rows, columns: &[usize]) -> Batches {
    let columns = columns.to_vec();
    let mut rows = rows;
    Box::new(std::iter::from_fn(move || {
        // A batch is made once a row is there for it, so the call past the
        // last row allocates none.
        let first = match rows.next()? {
            Ok((_, row)) => row,
            Err(e) => return Some(Err(e)),
        };
        let mut batch = Batch::empty(columns.len());
        batch.push(&first, &columns);
        while batch.rows < BATCH_ROWS {
            match rows.next() {
                Some(Ok((_, row))) => batch.push(&row, &columns),
                Some(Err(e)) => return Some(Err(e)),
                None => break,
            }
        }
        (batch.rows > 0).then_some(Ok(batch))
    }))
}

// Unit tests of columns of values, of integers and of approximate numbers,
// and of their cells (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
