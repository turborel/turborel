//! \[DESIGN\] (RULES.md D3900) The keys of a table's groups as rows of
//! words. A row begins with a bit for each grouping column, set where the
//! group's value of it is null, in as many words as the columns take, and
//! then holds each column's words in the columns' order, as many as its
//! form takes (`Form::words`): one of an integer, an approximate number,
//! a datetime or a truth value, three of a character string, none of a
//! column of values or of nulls alone. A text's third word tells where it
//! lies, so it is left out when rows are compared (`Form::compared`). A
//! null's words are 0, so two rows of one form whose compared words are
//! equal hold equal keys but for the octets of their texts past the
//! twelve the words hold (`equal.rs`).
//!
//! Row-major keys follow the hash tables of vectorized and compiled
//! engines alike, whose payload keeps a group's key in one place so a
//! probe that meets it reads one line (Kersten et al., "Everything You
//! Always Wanted to Know About Compiled and Vectorized Queries But Were
//! Afraid to Ask", VLDB 2018, and the row layout of Leis et al.'s
//! morsel-driven aggregation, SIGMOD 2014). A key held a lane a column
//! reads one line a column. Past the caches each is a miss of its own.
//!
//! A lane's form is set by its first value not null, and a lane turns
//! into values once, as `keys.rs` says. Each change of a form lays the
//! rows out anew, the words of every other lane moved as they are. So
//! it happens at most twice a lane, and a table's keys take their form
//! from the first group of each lane that is not null.

use super::lane::Form;

/// The bits of a word, the columns a word of null bits tells of.
const BITS: usize = 64;

/// A table's keys as rows of words.
#[derive(Debug, Default)]
pub(super) struct Rows {
    /// The rows, one after another.
    pub(super) words: Vec<u64>,
    /// The words of a row.
    pub(super) stride: usize,
    /// The words of null bits a row begins with.
    flags: usize,
    /// How many rows.
    pub(super) len: usize,
    /// The rows given room once the first is appended.
    pub(super) room: usize,
    /// Each lane's form, which the rows are laid out by.
    pub(super) form: Vec<Form>,
    /// Whether no lane is of values, so two rows of its form hold equal
    /// keys if their words are equal and their long texts too.
    pub(super) plain: bool,
}

/// The word of null bits, and the bit in it, of the `lane`th column.
fn flag_of(lane: usize) -> (usize, u64) {
    let bit = lane.checked_rem(BITS).and_then(|bit| u32::try_from(bit).ok()).and_then(|bit| 1_u64.checked_shl(bit));
    (lane.checked_div(BITS).unwrap_or(0), bit.unwrap_or(0))
}

impl Rows {
    /// No rows yet, of `width` columns, every one of no form.
    pub(super) fn of_width(width: usize) -> Rows {
        let flags = width.div_ceil(BITS);
        Rows { stride: flags, flags, form: vec![Form::Unset; width], plain: true, ..Rows::default() }
    }

    /// No rows, of its layout, with room for `room` rows.
    pub(super) fn empty_like(&self, room: usize) -> Rows {
        let words = Vec::with_capacity(room.saturating_mul(self.stride));
        Rows { words, stride: self.stride, flags: self.flags, len: 0, room, form: self.form.clone(), plain: self.plain }
    }

    /// Where row `g` begins in `words`.
    fn start(&self, g: usize) -> usize {
        g.saturating_mul(self.stride)
    }

    /// Row `g`, every word of it.
    pub(super) fn row(&self, g: usize) -> &[u64] {
        let from = self.start(g);
        self.words.get(from..from.saturating_add(self.stride)).unwrap_or_default()
    }

    /// The words of row `g` from its `at`th on, as a lane at `at` reads
    /// its own.
    pub(super) fn words_at(&self, g: usize, at: usize) -> &[u64] {
        let from = self.start(g);
        self.words.get(from.saturating_add(at)..from.saturating_add(self.stride)).unwrap_or_default()
    }

    /// Sets the `at`th word of row `g` to `word`.
    pub(super) fn set(&mut self, g: usize, at: usize, word: u64) {
        let place = self.start(g).saturating_add(at);
        if let Some(held) = self.words.get_mut(place) {
            *held = word;
        }
    }

    /// Whether row `g`'s value of the `lane`th column is null.
    pub(super) fn is_null(&self, g: usize, lane: usize) -> bool {
        let (word, bit) = flag_of(lane);
        self.words.get(self.start(g).saturating_add(word)).is_some_and(|&flags| flags & bit != 0)
    }

    /// Marks row `g`'s value of the `lane`th column null.
    pub(super) fn set_null(&mut self, g: usize, lane: usize) {
        let (word, bit) = flag_of(lane);
        let place = self.start(g).saturating_add(word);
        if let Some(flags) = self.words.get_mut(place) {
            *flags |= bit;
        }
    }

    /// Appends a row of no value yet, every word 0, and gives its number.
    /// The first takes room for the rows it was given room for.
    pub(super) fn appended(&mut self) -> usize {
        if self.words.capacity() == 0 {
            self.words.reserve(self.room.saturating_mul(self.stride));
        }
        let g = self.len;
        self.words.resize(self.words.len().saturating_add(self.stride), 0);
        self.len = self.len.saturating_add(1);
        g
    }

    /// Appends `count` rows of no value yet.
    pub(super) fn grown(&mut self, count: usize) {
        self.words.resize(self.words.len().saturating_add(count.saturating_mul(self.stride)), 0);
        self.len = self.len.saturating_add(count);
    }

    /// Appends row `i` of `other`, of the same layout, as it is.
    pub(super) fn copied(&mut self, other: &Rows, i: usize) {
        self.words.extend_from_slice(other.row(i));
        self.len = self.len.saturating_add(1);
    }

    /// Room for `more` rows more.
    pub(super) fn reserve(&mut self, more: usize) {
        self.words.reserve(more.saturating_mul(self.stride));
    }

    /// Keeps the first `len` rows.
    pub(super) fn shorten(&mut self, len: usize) {
        self.words.truncate(len.saturating_mul(self.stride));
        self.len = self.len.min(len);
    }

    /// The words of null bits a row begins with.
    pub(super) fn flags(&self) -> usize {
        self.flags
    }

    /// The bytes it holds.
    pub(super) fn bytes(&self) -> usize {
        self.words.capacity().saturating_mul(size_of::<u64>())
    }

    /// The place in a row of each lane's words, by `form`, and the words
    /// of a row so laid out.
    pub(super) fn laid_out(&self, form: &[Form]) -> (Vec<usize>, usize) {
        let mut at = self.flags;
        let places = form
            .iter()
            .map(|lane| {
                let place = at;
                at = at.saturating_add(lane.words());
                place
            })
            .collect();
        (places, at)
    }

    /// \[DESIGN\] (RULES.md D3900) Lays its rows out by `form`, each lane's
    /// words at `places` of a row of `stride` words, those of `old` places.
    /// A lane whose form is the same keeps its words, moved. Any other's
    /// are 0, to be written by `derived` of each row that is not null.
    pub(super) fn relaid(
        &mut self,
        (form, places, stride): (Vec<Form>, &[usize], usize),
        old: &[usize],
        derived: impl Fn(usize, usize, &mut [u64]),
    ) {
        let mut words = vec![0_u64; self.len.saturating_mul(stride)];
        for (g, row) in words.chunks_exact_mut(stride.max(1)).enumerate().take(self.len) {
            let held = self.row(g);
            if let (Some(to), Some(from)) = (row.get_mut(..self.flags), held.get(..self.flags)) {
                to.copy_from_slice(from);
            }
            for (lane, ((now, was), (&to, &from))) in form.iter().zip(&self.form).zip(places.iter().zip(old)).enumerate() {
                let n = now.words();
                let Some(into) = row.get_mut(to..to.saturating_add(n)) else { continue };
                match held.get(from..from.saturating_add(n)).filter(|_| now == was) {
                    Some(kept) => into.copy_from_slice(kept),
                    None if !is_flagged(held, lane) => derived(lane, g, into),
                    None => {}
                }
            }
        }
        self.plain = !form.contains(&Form::Values);
        (self.words, self.stride, self.form) = (words, stride, form);
    }
}

/// Whether `row`'s null bit of the `lane`th column is set.
fn is_flagged(row: &[u64], lane: usize) -> bool {
    let (word, bit) = flag_of(lane);
    row.get(word).is_some_and(|&flags| flags & bit != 0)
}
