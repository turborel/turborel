//! \[DESIGN\] (RULES.md D1577) A full-text index's document numbers. A
//! document is numbered by its row, the row's id in the high 48 bits and
//! its place among the row's documents, its sequence, in the low 16. So
//! the numbers sort as the rows do, and a term's postings, its blocks and
//! every search's documents come in row order. The row ids are the log's,
//! so a range of rows names the same documents in every member's copy of
//! the index, whatever order each member added them in (RULES.md D1508,
//! D1578). Rows `from` up to `to` are the numbers `from << 16` up to
//! `to << 16`.
//!
//! A row has more than one document only while versions of it holding
//! different documents are kept for older snapshots. A document's
//! sequence is the least that none of its row's other documents holds,
//! chosen under the row's stripe lock as it is first counted, so a writer
//! and a fill beside it choose the same number of one row and document
//! (RULES.md D1568). A whole load numbers each row's documents in their
//! hashes' order from 0, as the least free gives them added in that order.
//! A row of an id past `MOST_ROW`, or with more than `MOST_SEQUENCE` other
//! documents at once, is refused with SQLCODE -900. The last number of
//! all is no document's, as it ends a search's streams.
//!
//! A number is written in a key as its eight bytes big-endian. A
//! document's entry keeps its sequence alone, as its key holds the row
//! (`keys.rs`). In a block,
//! a number is written after the one before it as its rows' difference
//! shifted left one bit, the low bit set if a sequence follows, and then
//! the sequence, variable-length integers each (`block.rs`). A document of
//! sequence 0, nearly every one, costs its block what its rows' difference
//! costs.

use std::ops::Bound;

use super::FullTextIndex;
use super::keys::{Doc, DocumentValue, VARINT_SHIFT, corrupt, document_of, put_varint, row_range, take_varint};
use crate::engine::tree::Direction;
use crate::error::{Code, Result, SqlError};
use crate::storage::RowId;

/// \[DESIGN\] A document's number, its row and its sequence.
pub(super) type DocNo = u64;

/// \[DESIGN\] The bits of a document number below its row, a sequence's.
pub(super) const SEQUENCE_BITS: u32 = 16;

/// \[DESIGN\] The greatest sequence, 65,535.
pub(super) const MOST_SEQUENCE: u64 = (1 << SEQUENCE_BITS) - 1;

/// \[DESIGN\] The greatest row id a full-text index numbers, 2^48 less 1.
pub(super) const MOST_ROW: RowId = DocNo::MAX >> SEQUENCE_BITS;

/// Bytes of a document number in a key.
pub(super) const DOCNO_BYTES: usize = size_of::<DocNo>();

/// The number of the document of `row` at `sequence`.
///
/// # Errors
///
/// SQLCODE -900 if the row's id is past `MOST_ROW` or the sequence past
/// `MOST_SEQUENCE`, or the number would be the last of all.
pub(super) fn numbered(row: RowId, sequence: u64) -> Result<DocNo> {
    if row > MOST_ROW {
        return Err(refused(&format!("row {row}, as it numbers rows of ids up to {MOST_ROW}")));
    }
    // The last number of all ends a search's streams (`cursor.rs`), so
    // the last row's last sequence is no document's.
    if sequence > MOST_SEQUENCE || (row == MOST_ROW && sequence == MOST_SEQUENCE) {
        return Err(refused(&format!(
            "a document of row {row}, as it numbers {} documents of a row at once",
            MOST_SEQUENCE.saturating_add(1)
        )));
    }
    Ok((row << SEQUENCE_BITS) | sequence)
}

/// A row past what a full-text index numbers.
fn refused(what: &str) -> SqlError {
    SqlError::new(Code::Unsupported, format!("[EXTENSION] a full-text index cannot number {what} (RULES.md D1577)"))
}

/// The row of document number `docno`.
pub(super) fn row_of(docno: DocNo) -> RowId {
    docno >> SEQUENCE_BITS
}

/// The sequence of document number `docno`.
pub(super) fn sequence_of(docno: DocNo) -> u64 {
    docno & MOST_SEQUENCE
}

/// The first document number of `row`, of sequence 0; the last number of
/// all for a row past `MOST_ROW`, which holds none.
pub(super) fn first_of(row: RowId) -> DocNo {
    if row > MOST_ROW { DocNo::MAX } else { row << SEQUENCE_BITS }
}

/// The last document number `row` may have; the last of all for a row
/// past `MOST_ROW`.
pub(super) fn last_of(row: RowId) -> DocNo {
    if row > MOST_ROW { DocNo::MAX } else { (row << SEQUENCE_BITS) | MOST_SEQUENCE }
}

/// `docno`'s bytes in a key, big-endian, so they sort as the numbers do.
pub(super) fn docno_bytes(docno: DocNo) -> [u8; DOCNO_BYTES] {
    docno.to_be_bytes()
}

/// The document number `bytes` hold, as `docno_bytes` wrote it.
///
/// # Errors
///
/// SQLCODE -916 if they are not `DOCNO_BYTES` long.
pub(super) fn docno_from(bytes: &[u8]) -> Result<DocNo> {
    Ok(DocNo::from_be_bytes(bytes.try_into().map_err(|_| corrupt())?))
}

/// The least sequence not among `held`, those of a row's other documents.
/// It may be past `MOST_SEQUENCE`, which `numbered` refuses.
pub(super) fn least_free(held: &[u64]) -> u64 {
    let mut sorted = held.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut free = 0_u64;
    for sequence in sorted {
        if sequence != free {
            break;
        }
        free = free.saturating_add(1);
    }
    free
}

/// What a row's stripe lock finds of a document as it is counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Found {
    /// It is there, of its entry's value.
    Counted(DocumentValue),
    /// It is not, and takes this number.
    Fresh(DocNo),
}

impl FullTextIndex {
    /// `doc`'s entry if it is there, else the number it takes, the least
    /// sequence its row's other documents leave free. The caller holds the
    /// row's stripe lock, so no other add or remove of the row runs
    /// meanwhile, and a writer and a fill beside it find the same.
    ///
    /// # Errors
    ///
    /// The tree's; SQLCODE -916 if an entry is malformed; SQLCODE -900 if
    /// the row is past what the index numbers (`numbered`).
    pub(super) fn found(&self, doc: Doc) -> Result<Found> {
        let (lower, upper) = row_range(doc.row);
        let mut held = Vec::new();
        for entry in self.tree.scan(Bound::Included(&lower), Bound::Excluded(&upper), Direction::Forward) {
            let (key, value) = entry?;
            let value = DocumentValue::decode(&value, doc.row)?;
            if document_of(&key)? == doc {
                return Ok(Found::Counted(value));
            }
            held.push(sequence_of(value.docno));
        }
        Ok(Found::Fresh(numbered(doc.row, least_free(&held))?))
    }

    /// What each of `docs`, documents of one row in their hashes' order,
    /// finds as it is counted, as `found` finds it with those before it
    /// counted first. The row is read once.
    ///
    /// # Errors
    ///
    /// As `found`.
    pub(super) fn found_in_row(&self, docs: &[Doc]) -> Result<Vec<Found>> {
        let Some(first) = docs.first() else { return Ok(Vec::new()) };
        let (lower, upper) = row_range(first.row);
        let mut there = Vec::new();
        for entry in self.tree.scan(Bound::Included(&lower), Bound::Excluded(&upper), Direction::Forward) {
            let (key, value) = entry?;
            there.push((document_of(&key)?, DocumentValue::decode(&value, first.row)?));
        }
        let mut held: Vec<u64> = there.iter().map(|(_, value)| sequence_of(value.docno)).collect();
        let mut out = Vec::with_capacity(docs.len());
        for doc in docs {
            if let Some((_, value)) = there.iter().find(|(at, _)| at == doc) {
                out.push(Found::Counted(*value));
                continue;
            }
            let docno = numbered(doc.row, least_free(&held))?;
            held.push(sequence_of(docno));
            out.push(Found::Fresh(docno));
        }
        Ok(out)
    }
}

/// Appends `docno` as it follows `before` in a block, its rows'
/// difference shifted left one bit, the low bit set if a sequence other
/// than 0 follows, then that sequence. `docno` is at least `before`.
pub(super) fn put_after(out: &mut Vec<u8>, before: DocNo, docno: DocNo) {
    let rows = row_of(docno).saturating_sub(row_of(before));
    let sequence = sequence_of(docno);
    put_varint(out, (rows << 1_u32) | u64::from(sequence != 0));
    if sequence != 0 {
        put_varint(out, sequence);
    }
}

/// The bytes `put_after` takes of `docno` after `before`.
pub(super) fn after_len(before: DocNo, docno: DocNo) -> usize {
    let rows = row_of(docno).saturating_sub(row_of(before));
    let sequence = sequence_of(docno);
    let head = varint_len((rows << 1_u32) | u64::from(sequence != 0));
    if sequence == 0 { head } else { head.saturating_add(varint_len(sequence)) }
}

/// The bytes `value` takes as a variable-length integer.
pub(super) fn varint_len(value: u64) -> usize {
    let bits = u64::BITS.saturating_sub(value.leading_zeros()).max(1);
    usize::try_from(bits.div_ceil(VARINT_SHIFT)).unwrap_or(usize::MAX)
}

/// The document number at the front of `bytes`, written after `before`
/// by `put_after`, and the rest.
///
/// # Errors
///
/// SQLCODE -916 if it is cut short, or its row or sequence is past the
/// last.
pub(super) fn take_after(bytes: &[u8], before: DocNo) -> Result<(DocNo, &[u8])> {
    let (head, rest) = take_varint(bytes)?;
    let row = row_of(before).checked_add(head >> 1_u32).filter(|row| *row <= MOST_ROW).ok_or_else(corrupt)?;
    if head & 1 == 0 {
        return Ok((first_of(row), rest));
    }
    let (sequence, rest) = take_varint(rest)?;
    Ok((numbered(row, sequence).map_err(|_| corrupt())?, rest))
}

// Unit tests of numbers by row read back as written, in a block's form
// and whole, and of the least sequence free (RULES.md R-TEST-1, R-TEST-2).
#[cfg(test)]
mod tests;
