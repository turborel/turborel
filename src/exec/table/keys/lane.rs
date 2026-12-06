//! \[DESIGN\] (RULES.md D356, D3900) A grouping column's lane, what its
//! words in each group's row do not tell (`rows.rs`). A lane of integers or
//! of truth values holds nothing but its type, as each group's value is its
//! word. A lane of approximate numbers or of datetimes holds each group's
//! value as its first row gave it, as its word is the value compared, -0
//! as 0 and a datetime's instant. A lane of texts holds their octets in
//! chunks (`texts.rs`), its words their length and first octets. A lane
//! of values holds each with its key's bytes, and no word.

use crate::exec::batch::put_key;
use crate::storage::Cell;
use crate::value::datetime::Moment;
use crate::value::{Datetime, Value};

use super::super::hash::canonical;
use super::texts::header;
use super::{Chunks, Keys};

/// A datetime no group holds, in the place of a null's.
pub(super) const NO_DATETIME: Datetime = Datetime { moment: Moment::Date, utc: 0, zone: 0, zoned: false, precision: 0 };

/// A lane's form, which lays out its words in a row: of no type yet,
/// integers of a scale, approximate numbers, datetimes, truth values,
/// texts compared unpadded or padded, or values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Form {
    Unset,
    Ints(u32),
    Floats,
    Datetimes,
    Bools,
    Texts(bool),
    Values,
}

impl Form {
    /// The words a row holds of a lane of this form.
    pub(super) fn words(self) -> usize {
        match self {
            Form::Unset | Form::Values => 0,
            Form::Ints(_) | Form::Floats | Form::Datetimes | Form::Bools => 1,
            Form::Texts(_) => 3,
        }
    }

    /// \[DESIGN\] (RULES.md D3900) The words of those a row holds of a
    /// lane of this form that equal values share, all but the third of a
    /// text's, which tells where it lies.
    pub(super) fn compared(self) -> usize {
        match self {
            Form::Texts(_) => 2,
            Form::Unset | Form::Values | Form::Ints(_) | Form::Floats | Form::Datetimes | Form::Bools => self.words(),
        }
    }
}

/// A lane's values, by type, beyond its words.
#[derive(Debug, Default)]
pub(super) enum Data {
    /// No value yet, every group's null.
    #[default]
    Unset,
    Ints {
        scale: u32,
    },
    Floats(Vec<f64>),
    Datetimes(Vec<Datetime>),
    Bools,
    /// Character strings, in chunks that never move (RULES.md D1255).
    Texts(Chunks),
    Values {
        values: Vec<Value>,
        keys: Vec<u8>,
        ends: Vec<usize>,
    },
}

/// The exact number of `cell`, units and scale, if it is one.
pub(super) fn exact_of(cell: Cell<'_>) -> Option<(i128, u32)> {
    match cell {
        Cell::Exact(units, scale) => Some((i128::from(units), scale)),
        Cell::Value(Value::Exact(d)) => Some((d.units, d.scale)),
        Cell::Value(_) | Cell::Approx(_) | Cell::Text(_) | Cell::Datetime(_) | Cell::Bool(_) | Cell::Null => None,
    }
}

/// The approximate number of `cell`, if it is one.
pub(super) fn approx_of(cell: Cell<'_>) -> Option<f64> {
    match cell {
        Cell::Approx(f) | Cell::Value(&Value::Approx(f)) => Some(f),
        Cell::Value(_) | Cell::Exact(..) | Cell::Text(_) | Cell::Datetime(_) | Cell::Bool(_) | Cell::Null => None,
    }
}

/// The datetime of `cell`, if it is one.
pub(super) fn datetime_of(cell: Cell<'_>) -> Option<Datetime> {
    match cell {
        Cell::Datetime(d) | Cell::Value(&Value::Datetime(d)) => Some(d),
        Cell::Value(_) | Cell::Exact(..) | Cell::Approx(_) | Cell::Text(_) | Cell::Bool(_) | Cell::Null => None,
    }
}

/// The truth value of `cell`, if it is one.
pub(super) fn bool_of(cell: Cell<'_>) -> Option<bool> {
    match cell {
        Cell::Bool(b) | Cell::Value(&Value::Bool(b)) => Some(b),
        Cell::Value(_) | Cell::Exact(..) | Cell::Approx(_) | Cell::Text(_) | Cell::Datetime(_) | Cell::Null => None,
    }
}

/// The text of `cell`, if it is a character string.
pub(super) fn text_of(cell: Cell<'_>) -> Option<&str> {
    match cell {
        Cell::Text(text) => Some(text),
        Cell::Value(Value::Char(s)) => Some(s),
        Cell::Value(_) | Cell::Exact(..) | Cell::Approx(_) | Cell::Datetime(_) | Cell::Bool(_) | Cell::Null => None,
    }
}

impl Data {
    /// The lane of `cell`'s type, its first `nulls` groups null.
    pub(super) fn of(cell: Cell<'_>, nulls: usize) -> Data {
        let mut data = if let Some((_, scale)) = exact_of(cell) {
            Data::Ints { scale }
        } else if approx_of(cell).is_some() {
            Data::Floats(Vec::new())
        } else if datetime_of(cell).is_some() {
            Data::Datetimes(Vec::new())
        } else if bool_of(cell).is_some() {
            Data::Bools
        } else if text_of(cell).is_some() {
            Data::Texts(Chunks::default())
        } else {
            Data::Values { values: Vec::new(), keys: Vec::new(), ends: Vec::new() }
        };
        (0..nulls).for_each(|_| data.push_null());
        data
    }

    /// Appends `cell`, not null, and gives its words, if its type holds it.
    /// A text's words are of it compared unpadded if `unpadded`.
    fn push(&mut self, cell: Cell<'_>, unpadded: bool) -> Option<[u64; 3]> {
        match self {
            Data::Unset => None,
            Data::Ints { scale } => {
                let unit = exact_of(cell).filter(|&(_, s)| s == *scale).and_then(|(u, _)| i64::try_from(u).ok())?;
                Some([unit.cast_unsigned(), 0, 0])
            }
            Data::Floats(numbers) => approx_of(cell).map(|f| {
                numbers.push(f);
                [canonical(f), 0, 0]
            }),
            Data::Datetimes(datetimes) => datetime_of(cell).map(|d| {
                datetimes.push(d);
                [d.utc.cast_unsigned(), 0, 0]
            }),
            Data::Bools => bool_of(cell).map(|b| [u64::from(b), 0, 0]),
            Data::Texts(texts) => {
                let text = text_of(cell)?;
                let told = texts.push(text);
                let [first, second] = header(text, unpadded);
                told.then(|| [first, second, texts.span_word(texts.groups().saturating_sub(1))])
            }
            Data::Values { values, keys, ends } => {
                put_key(cell, keys);
                ends.push(keys.len());
                values.push(cell.to_value());
                Some([0, 0, 0])
            }
        }
    }

    /// Appends a null's place.
    fn push_null(&mut self) {
        match self {
            Data::Unset | Data::Ints { .. } | Data::Bools => {}
            Data::Floats(numbers) => numbers.push(0.0_f64),
            Data::Datetimes(datetimes) => datetimes.push(NO_DATETIME),
            Data::Texts(texts) => texts.push_null(),
            Data::Values { values, keys, ends } => {
                put_key(Cell::Null, keys);
                ends.push(keys.len());
                values.push(Value::Null);
            }
        }
    }
}

/// A grouping column's lane of a table's keys.
#[derive(Debug, Default)]
pub(super) struct Lane {
    /// [ISO/IEC 9075-2:2023 §4.3.2] Whether its character strings are
    /// equal only if their octets are, no space padding either, as a
    /// column grouped under a collation of NO PAD that orders strings as
    /// their octets do (RULES.md D1183).
    pub(super) unpadded: bool,
    pub(super) data: Data,
    /// \[DESIGN\] (RULES.md D1274) Whether a group's may be null.
    pub(super) nulled: bool,
    /// What its values hold apart from themselves (`spill::heap_bytes`).
    pub(super) heap: usize,
    /// The groups its vector is given room for when its first value
    /// tells its type.
    pub(super) room: usize,
    /// Where its words lie in a row.
    pub(super) at: usize,
}

impl Lane {
    /// Its form.
    pub(super) fn form(&self) -> Form {
        match &self.data {
            Data::Unset => Form::Unset,
            Data::Ints { scale } => Form::Ints(*scale),
            Data::Floats(_) => Form::Floats,
            Data::Datetimes(_) => Form::Datetimes,
            Data::Bools => Form::Bools,
            Data::Texts(_) => Form::Texts(self.unpadded),
            Data::Values { .. } => Form::Values,
        }
    }

    /// Group `g`'s value, not null, as a cell, its words `words`.
    pub(super) fn cell<'a>(&'a self, g: usize, words: &[u64]) -> Cell<'a> {
        let word = words.first().copied().unwrap_or(0);
        match &self.data {
            Data::Unset => None,
            Data::Ints { scale } => Some(Cell::Exact(word.cast_signed(), *scale)),
            Data::Floats(numbers) => numbers.get(g).map(|&f| Cell::Approx(f)),
            Data::Datetimes(datetimes) => datetimes.get(g).map(|&d| Cell::Datetime(d)),
            Data::Bools => Some(Cell::Bool(word != 0)),
            Data::Texts(texts) => texts.get(g).map(Cell::Text),
            Data::Values { values, .. } => values.get(g).map(Cell::Value),
        }
        .unwrap_or(Cell::Null)
    }

    /// Writes into `into` group `g`'s words, not null, of what the lane
    /// holds beyond them: an approximate number's, a datetime's or a
    /// text's. Of an integer or a truth value it writes nothing, as their
    /// words are all they hold.
    pub(super) fn derived(&self, g: usize, into: &mut [u64]) {
        let words = match &self.data {
            Data::Floats(numbers) => numbers.get(g).map(|&f| [canonical(f), 0, 0]),
            Data::Datetimes(datetimes) => datetimes.get(g).map(|d| [d.utc.cast_unsigned(), 0, 0]),
            Data::Texts(texts) => texts.get(g).map(|t| {
                let [first, second] = header(t, self.unpadded);
                [first, second, texts.span_word(g)]
            }),
            Data::Unset | Data::Ints { .. } | Data::Bools | Data::Values { .. } => None,
        };
        for (to, word) in into.iter_mut().zip(words.unwrap_or_default()) {
            *to = word;
        }
    }

    /// Gives back the room no group fills.
    pub(super) fn shrink(&mut self) {
        match &mut self.data {
            Data::Unset | Data::Ints { .. } | Data::Bools => {}
            Data::Floats(numbers) => numbers.shrink_to_fit(),
            Data::Datetimes(datetimes) => datetimes.shrink_to_fit(),
            Data::Texts(texts) => texts.shrink(),
            Data::Values { values, keys, ends } => {
                values.shrink_to_fit();
                keys.shrink_to_fit();
                ends.shrink_to_fit();
            }
        }
    }

    /// Keeps its first `len` groups.
    pub(super) fn shorten(&mut self, len: usize) {
        let end = |ends: &[usize]| len.checked_sub(1).and_then(|last| ends.get(last)).copied().unwrap_or(0);
        match &mut self.data {
            Data::Unset | Data::Ints { .. } | Data::Bools => {}
            Data::Floats(numbers) => numbers.truncate(len),
            Data::Datetimes(datetimes) => datetimes.truncate(len),
            Data::Texts(texts) => texts.shorten(len),
            Data::Values { values, keys, ends } => {
                keys.truncate(end(ends));
                values.truncate(len);
                ends.truncate(len);
            }
        }
        self.heap = self.held();
    }

    /// What its values hold apart from themselves, counted anew.
    pub(super) fn held(&self) -> usize {
        let Data::Values { values, .. } = &self.data else { return 0 };
        values.iter().map(crate::spill::heap_bytes).sum()
    }

    /// The bytes it holds beyond its words, of its vectors' room and what
    /// its values hold.
    pub(super) fn bytes(&self) -> usize {
        match &self.data {
            Data::Unset | Data::Ints { .. } | Data::Bools => 0,
            Data::Floats(numbers) => numbers.capacity().saturating_mul(size_of::<f64>()),
            Data::Datetimes(datetimes) => datetimes.capacity().saturating_mul(size_of::<Datetime>()),
            Data::Texts(texts) => texts.bytes(),
            Data::Values { values, keys, ends } => {
                let made = values.capacity().saturating_mul(size_of::<Value>()).saturating_add(self.heap);
                made.saturating_add(keys.capacity()).saturating_add(ends.capacity().saturating_mul(size_of::<usize>()))
            }
        }
    }

    /// Room for `more` values more in its vector, of a type.
    pub(super) fn reserve_data(&mut self, more: usize) {
        match &mut self.data {
            Data::Floats(numbers) => numbers.reserve(more),
            Data::Datetimes(datetimes) => datetimes.reserve(more),
            Data::Texts(texts) => texts.reserve(more),
            Data::Values { ends, .. } => ends.reserve(more),
            Data::Unset | Data::Ints { .. } | Data::Bools => {}
        }
    }
}

impl Keys {
    /// \[DESIGN\] (RULES.md D3900) Lays the rows out anew if a lane's form
    /// changed, each lane told where its words lie.
    pub(super) fn reformed(&mut self) {
        let form: Vec<Form> = self.lanes.iter().map(Lane::form).collect();
        if form == self.rows.form {
            return;
        }
        let (places, stride) = self.rows.laid_out(&form);
        let old: Vec<usize> = self.lanes.iter().map(|lane| lane.at).collect();
        let lanes = &self.lanes;
        self.rows.relaid((form, &places, stride), &old, |lane, g, into| lanes.get(lane).iter().for_each(|held| held.derived(g, into)));
        for (lane, &at) in self.lanes.iter_mut().zip(&places) {
            lane.at = at;
        }
    }

    /// Sets group `g`'s value of the `lane`th column to `cell`, the lane
    /// holding the values of the groups before it alone. A lane of no type
    /// takes `cell`'s, and one whose type cannot hold it turns into values
    /// first.
    pub(super) fn put(&mut self, lane: usize, g: usize, cell: Cell<'_>) {
        let Some(held) = self.lanes.get_mut(lane) else { return };
        if cell.is_null() {
            held.data.push_null();
            held.nulled = true;
            self.rows.set_null(g, lane);
            return;
        }
        if let Data::Unset = held.data {
            held.data = Data::of(cell, g);
            held.reserve_data(held.room);
            self.reformed();
        }
        let pushed = |keys: &mut Keys| keys.lanes.get_mut(lane).and_then(|of| of.data.push(cell, of.unpadded));
        let words = if let Some(words) = pushed(self) {
            words
        } else {
            self.widened(lane, g);
            pushed(self).unwrap_or_default()
        };
        let Some(written) = self.lanes.get_mut(lane) else { return };
        if let Data::Values { values, .. } = &written.data {
            written.heap = written.heap.saturating_add(values.last().map_or(0, crate::spill::heap_bytes));
        }
        let (at, count) = (written.at, written.form().words());
        for (n, word) in words.into_iter().enumerate().take(count) {
            self.rows.set(g, at.saturating_add(n), word);
        }
    }

    /// Turns the `lane`th lane into values, each of its first `len` groups'
    /// as it was, and its words given up.
    fn widened(&mut self, lane: usize, len: usize) {
        let mut data = Data::Values { values: Vec::new(), keys: Vec::new(), ends: Vec::new() };
        for g in 0..len {
            let cell = self.cell(lane, g);
            if cell.is_null() {
                data.push_null();
            } else {
                data.push(cell, false);
            }
        }
        if let Some(held) = self.lanes.get_mut(lane) {
            held.data = data;
            held.heap = held.held();
        }
        self.reformed();
    }
}
