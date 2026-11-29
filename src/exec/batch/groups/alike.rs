//! \[DESIGN\] (RULES.md D1323) Rows of one key that come one after
//! another, found before any is looked up. A table of groups takes a row
//! by its key's hash and a probe of its slots, and a store that keeps
//! rows as they were written holds the rows of one key in a row wherever
//! the data was made so. So each row's key is compared with the key of
//! the row given before it, a grouping column at a time over the
//! column's vector, and a row alike in every column goes to that row's
//! group, as the rows of a run of a grouping by one column of runs do
//! (RULES.md D31), whatever the number of the columns. Only the first
//! row of each such run is looked up.
//!
//! A column tells by its vector where it holds integers, datetimes,
//! the codes of a dictionary or character strings: two rows of one word,
//! or of the same octets, are of one value, and two nulls are of one
//! group [ISO/IEC 9075-2:2023 §7.13 GR2]. Two rows that differ so may
//! still be of one group, as two strings that differ by trailing spaces
//! are; they are two runs, and the table finds them one group. Of any
//! other column no run is told and every row is looked up, as before.

use crate::storage::sel::nth;
use crate::storage::{Batch, Column, Mask, Texts};

/// Where each run of rows alike in every column of `groups` ends among
/// the rows `rows` of `batch`, or all, counted in the order given, the
/// last their count: none of no row, of no column, or of a column that
/// tells no run by its vector.
pub(super) fn ends(batch: &Batch, groups: &[usize], rows: Option<&[u32]>) -> Option<Vec<usize>> {
    let count = rows.map_or(batch.rows, <[u32]>::len);
    if groups.is_empty() || count == 0 {
        return None;
    }
    // Whether the row given at each place begins a run, its key unlike
    // the key of the row before it in some column.
    let mut begins = vec![false; count];
    for &c in groups {
        match batch.columns.get(c)? {
            Column::Ints(ints) => marked((ints.units.as_slice(), ints.nulls.as_ref()), rows, &mut begins)?,
            Column::Datetimes(datetimes) => marked((datetimes.utc.as_slice(), datetimes.nulls.as_ref()), rows, &mut begins)?,
            Column::Texts(texts) => {
                if let Some(coded) = &texts.coded {
                    marked((coded.codes.as_slice(), texts.nulls.as_ref()), rows, &mut begins)?;
                } else {
                    marked_texts(texts, rows, &mut begins)?;
                }
            }
            Column::Values(_) | Column::Floats(_) | Column::Bools(_) | Column::Nulls(_) | Column::Late(_) => return None,
        }
    }
    Some(ends_of(&begins))
}

/// \[DESIGN\] (RULES.md D1436) The rows a run holds on average at
/// least, of a batch whose ends are gathered on a branch per row. A
/// branch the processor predicts costs about what the branch-free
/// gathering's store and add do, a cycle a row, and the branch is
/// mispredicted about once a run, at its end, which costs some 15 to 20
/// cycles on current cores. From 16 rows a run that penalty costs about
/// a cycle a row or less, so the branch costs no more than the store. A
/// sweep at 1, 4, 8, 16 and never found 16 as fast as never (RULES.md
/// D1436).
const BRANCHED_RUN: usize = 16;

/// \[DESIGN\] (RULES.md D1436) Where each run ends of the rows whose
/// beginnings `begins` marks, the last their count. The runs are
/// counted first, so the ends take room for them alone. Of runs of a
/// few rows each, a branch per row on whether it begins one is
/// mispredicted about as often as it is taken, so each place is written
/// where the next end goes and that place moves on by the mark alone,
/// as Ross, "Selection Conditions in Main Memory" (ACM TODS 29(1),
/// 2004, section 3) removes a selection's branch. Of runs of
/// `BRANCHED_RUN` rows or more on average, the branch is predicted but
/// at each run's end, and the places marked are kept on it.
fn ends_of(begins: &[bool]) -> Vec<usize> {
    let count = begins.len();
    let runs = begins.iter().skip(1).map(|&begun| usize::from(begun)).sum::<usize>();
    if runs.saturating_mul(BRANCHED_RUN) <= count {
        let mut ends: Vec<usize> = begins.iter().enumerate().skip(1).filter(|&(_, &begun)| begun).map(|(n, _)| n).collect();
        ends.push(count);
        return ends;
    }
    let mut ends = vec![count; runs.saturating_add(1)];
    let mut found = 0_usize;
    for (n, &begun) in begins.iter().enumerate().skip(1) {
        if let Some(end) = ends.get_mut(found) {
            *end = n;
        }
        found = found.saturating_add(usize::from(begun));
    }
    if let Some(last) = ends.last_mut() {
        *last = count;
    }
    ends
}

/// Marks in `begins` each row given, of `rows` or all, whose word of
/// `words` is unlike that of the row given before it, a null alike a
/// null alone: none if a row given lies past the words.
fn marked<T: PartialEq>((words, nulls): (&[T], Option<&Mask>), rows: Option<&[u32]>, begins: &mut [bool]) -> Option<()> {
    if rows.is_none() && nulls.is_none() {
        // Every row, none null: each word against the one before it.
        if words.len() != begins.len() {
            return None;
        }
        for (begun, pair) in begins.iter_mut().skip(1).zip(words.windows(2)) {
            *begun |= pair.first() != pair.last();
        }
        return Some(());
    }
    let null = |r: usize| nulls.is_some_and(|nulls| nulls.get(r));
    let mut before: Option<(&T, bool)> = None;
    for (n, begun) in begins.iter_mut().enumerate() {
        let r = nth(rows, n);
        let this = (words.get(r)?, null(r));
        if let Some((word, was_null)) = before {
            let alike = if was_null || this.1 { was_null && this.1 } else { word == this.0 };
            *begun |= !alike;
        }
        before = Some(this);
    }
    Some(())
}

/// As `marked`, of the character strings of `texts`, each held as its
/// own text: a row is unlike the row given before it unless both are
/// null or their octets are the same.
fn marked_texts(texts: &Texts, rows: Option<&[u32]>, begins: &mut [bool]) -> Option<()> {
    if texts.nulls.is_none() {
        return marked_octets((texts.text.as_bytes(), &texts.ends), rows, begins);
    }
    let mut before: Option<Option<&str>> = None;
    for (n, begun) in begins.iter_mut().enumerate() {
        let r = nth(rows, n);
        if r >= texts.len() {
            return None;
        }
        // A null gives none, and is alike a null alone.
        let this = texts.get(r);
        if let Some(text) = before {
            *begun |= text != this;
        }
        before = Some(this);
    }
    Some(())
}

/// As `marked_texts`, of strings none of which is null, of the rows
/// `rows` or all: each string's octets, the part of `octets` between
/// the end before its own in `ends` and its own, against those of the
/// string given before it, their lengths first, so two empty strings
/// and two strings of unlike lengths are told with no octet read, and no
/// string is read as characters.
fn marked_octets((octets, ends): (&[u8], &[usize]), rows: Option<&[u32]>, begins: &mut [bool]) -> Option<()> {
    let mut before: &[u8] = &[];
    for (n, begun) in begins.iter_mut().enumerate() {
        let r = nth(rows, n);
        let from = r.checked_sub(1).map_or(Some(0), |p| ends.get(p).copied())?;
        let this = octets.get(from..*ends.get(r)?)?;
        if n > 0 {
            *begun |= this.len() != before.len() || (!this.is_empty() && this != before);
        }
        before = this;
    }
    Some(())
}

// Unit tests: the runs told of each kind of vector, of selected rows and
// of nulls, and none told of a vector that tells none (RULES.md
// R-TEST-1).
#[cfg(test)]
mod tests;
