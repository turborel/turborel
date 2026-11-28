//! \[DESIGN\] (RULES.md D1291) A regular expression function over a
//! vector of a dictionary's codes (`storage::Coded`). A column store
//! gives a character string column's rows as codes of the entries of its
//! chunks' dictionaries, and many rows read one entry, so the function
//! is run once of each entry a row reads and its result given to every
//! row of that entry's code.
//!
//! An entry no row reads is not run. A row filtered out above the call
//! leaves its entry in the dictionary, and the call of that entry may
//! raise an error the query never raised a row at a time. A dictionary of
//! more entries than the vector has rows is read a row at a time, as its
//! entries would be marked for nothing (`exec/batch/expr/compare.rs`
//! judges a comparison by the same rule).
//!
//! \[DESIGN\] (RULES.md D1347) A vector's entries are its chunks'
//! dictionaries one after another, so a string read in two chunks is two
//! entries. Each string read is run once a vector, at its first entry,
//! and the rows of a later entry of it take the first's code. Nothing is
//! kept from one vector to the next, nor from one statement to another.

use crate::hash::xxhash::{Xxh3BuildHasher, Xxh3Map};
use crate::storage::mask::index;
use crate::storage::{Coded, Mask, Texts};

/// The dictionary `subjects` are codes of, and of each of its entries
/// whether a row not null reads it: none unless `subjects` are codes, one
/// of each of `rows` rows, of a dictionary of no more entries than rows.
pub(super) fn read(subjects: &Texts, rows: usize) -> Option<(&Coded, Vec<bool>)> {
    let coded = subjects.coded.as_deref().filter(|coded| coded.codes.len() == rows && coded.entries.len() <= rows)?;
    let mut read = vec![false; coded.entries.len()];
    for (n, &code) in coded.codes.iter().enumerate() {
        if let Some(entry) = read.get_mut(index(code)).filter(|_| !subjects.is_null(n)) {
            *entry = true;
        }
    }
    Some((coded, read))
}

/// \[DESIGN\] (RULES.md D1347) Of the entries of `coded` that `read`
/// marks, each but the first of a string unmarked, and each row's code
/// that of its string's first entry; none, and `read` as it was, if no
/// string read is two entries. A null entry is left as it is.
pub(super) fn firsts(coded: &Coded, read: &mut [bool]) -> Option<Vec<u32>> {
    let wanted = read.iter().filter(|r| **r).count();
    let mut first: Xxh3Map<&str, u32> = Xxh3Map::with_capacity_and_hasher(wanted, Xxh3BuildHasher::default());
    let mut to: Vec<Option<u32>> = vec![None; read.len()];
    for (e, marked) in read.iter_mut().enumerate() {
        let (Some(text), Ok(own)) = (coded.entries.get(e).filter(|_| *marked), u32::try_from(e)) else { continue };
        let at = *first.entry(text).or_insert(own);
        if at != own {
            *marked = false;
            if let Some(slot) = to.get_mut(e) {
                *slot = Some(at);
            }
        }
    }
    let later = |code: u32| to.get(index(code)).copied().flatten();
    to.iter().any(Option::is_some).then(|| coded.codes.iter().map(|&code| later(code).unwrap_or(code)).collect())
}

/// Which rows of `subjects`, of the entries' codes `codes`, are given a
/// null: a row that is null, and one whose entry `given` says was given
/// no value, as an entry read by no row, or past the dictionary's end, is
/// given none. None if no row is.
pub(super) fn nulls(subjects: &Texts, codes: &[u32], given: &[bool]) -> Option<Mask> {
    let mut nulls = Mask::none(codes.len());
    for (n, &code) in codes.iter().enumerate() {
        if subjects.is_null(n) || given.get(index(code)) != Some(&true) {
            nulls.set(n);
        }
    }
    nulls.any().then_some(nulls)
}
