//! \[DESIGN\] (RULES.md D1577) A full-text index's document numbers. A
//! document is numbered by its row, the row's id in the high bits and its
//! place among the row's documents, its sequence, in the low 64. So the numbers sort as the rows do, and a term's
//! postings, its blocks and every search's documents come in row order.
//! The row ids are the log's, so a range of rows names the same documents
//! in every member's copy of the index, whatever order each member added
//! them in (RULES.md D1508, D1578).
//!
//! A row has more than one document only while versions of it holding
//! different documents are kept for older snapshots. A document's
//! sequence is the least that none of its row's other documents holds,
//! chosen under the row's stripe lock as it is first counted, so a writer
//! and a fill beside it choose the same number of one row and document
//! (RULES.md D1568). A whole load numbers each row's documents in their
//! hashes' order from 0, as the least free gives them added in that order.
//!
//! A number is written as `DOCNO_BYTES` bytes big-endian, the row's eight
//! and the sequence's eight, so every row id fits and a row never runs
//! out of sequences, as it would need more documents at once than a tree
//! holds entries. In a block, a number is
//! written after the one before it as its rows' difference shifted left
//! one bit, the low bit set if a sequence follows, and then the sequence,
//! variable-length integers each (`block.rs`). A document of sequence 0,
//! nearly every one, costs its block what its rows' difference costs.

use std::ops::Bound;

use super::FullTextIndex;
use super::keys::{Doc, DocumentValue, corrupt, document_of, row_range};
use crate::engine::tree::Direction;
use crate::error::Result;
use crate::storage::RowId;

/// \[DESIGN\] A document's number, its row and its sequence.
pub(super) type DocNo = u128;

/// \[DESIGN\] The bits of a document number below its row, a sequence's.
pub(super) const SEQUENCE_BITS: u32 = 64;

/// Bytes of a document number in a key, the row's eight and the
/// sequence's eight.
pub(super) const DOCNO_BYTES: usize = size_of::<DocNo>();

/// The number of the document of `row` at `sequence`.
pub(super) fn numbered(row: RowId, sequence: u64) -> DocNo {
    (DocNo::from(row) << SEQUENCE_BITS) | DocNo::from(sequence)
}

/// The row of document number `docno`.
pub(super) fn row_of(docno: DocNo) -> RowId {
    RowId::try_from(docno >> SEQUENCE_BITS).unwrap_or(RowId::MAX)
}

/// The sequence of document number `docno`.
pub(super) fn sequence_of(docno: DocNo) -> u64 {
    u64::try_from(docno & DocNo::from(u64::MAX)).unwrap_or_default()
}

/// The first document number of `row`, of sequence 0.
pub(super) fn first_of(row: RowId) -> DocNo {
    numbered(row, 0)
}

/// The last document number `row` may have.
pub(super) fn last_of(row: RowId) -> DocNo {
    numbered(row, u64::MAX)
}

/// `docno`'s bytes in a key, big-endian, its row's and then its
/// sequence's, so they sort as the numbers do.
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
///
/// # Errors
///
/// SQLCODE -916 if the row holds every sequence, which no tree holds.
pub(super) fn least_free(held: &[u64]) -> Result<u64> {
    let mut sorted = held.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut free = 0_u64;
    for sequence in sorted {
        if sequence != free {
            break;
        }
        free = free.checked_add(1).ok_or_else(corrupt)?;
    }
    Ok(free)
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
    /// The tree's; SQLCODE -916 if an entry is malformed.
    pub(super) fn found(&self, doc: Doc) -> Result<Found> {
        let (lower, upper) = row_range(doc.row);
        let mut held = Vec::new();
        for entry in self.tree.scan(Bound::Included(&lower), Bound::Excluded(&upper), Direction::Forward) {
            let (key, value) = entry?;
            let value = DocumentValue::decode(&value)?;
            if document_of(&key)? == doc {
                return Ok(Found::Counted(value));
            }
            held.push(sequence_of(value.docno));
        }
        Ok(Found::Fresh(numbered(doc.row, least_free(&held)?)))
    }
}

/// The bits a varint byte carries.
const VARINT_SHIFT: u32 = 7;
/// The flag of a varint byte with more after it.
const VARINT_MORE: u8 = 0x80;
/// The bits of a varint byte's value.
const VARINT_MASK: u8 = 0x7F;
/// The most bytes a varint here takes, of a row's difference and its
/// flag, 65 bits in sevens.
const VARINT_MOST: usize = 10;

/// Appends `value` as a variable-length integer, seven bits a byte, low
/// first, the high bit set on every byte but the last.
fn put_varint(out: &mut Vec<u8>, mut value: u128) {
    while value > u128::from(VARINT_MASK) {
        out.push(u8::try_from(value & u128::from(VARINT_MASK)).unwrap_or_default() | VARINT_MORE);
        value >>= VARINT_SHIFT;
    }
    out.push(u8::try_from(value).unwrap_or_default());
}

/// The variable-length integer at the front of `bytes`, and the rest.
fn take_varint(bytes: &[u8]) -> Result<(u128, &[u8])> {
    let mut value = 0_u128;
    for (at, &byte) in bytes.iter().enumerate().take(VARINT_MOST) {
        let shift = u32::try_from(at).map_err(|_| corrupt())?.saturating_mul(VARINT_SHIFT);
        value |= u128::from(byte & VARINT_MASK).checked_shl(shift).unwrap_or_default();
        if byte & VARINT_MORE == 0 {
            return Ok((value, bytes.get(at.saturating_add(1)..).unwrap_or_default()));
        }
    }
    Err(corrupt())
}

/// The variable-length integer at the front of `bytes` as a u64.
fn take_u64(bytes: &[u8]) -> Result<(u64, &[u8])> {
    let (value, rest) = take_varint(bytes)?;
    Ok((u64::try_from(value).map_err(|_| corrupt())?, rest))
}

/// Appends `docno` as it follows `before` in a block, its rows'
/// difference shifted left one bit, the low bit set if a sequence other
/// than 0 follows, then that sequence. `docno` is at least `before`.
pub(super) fn put_after(out: &mut Vec<u8>, before: DocNo, docno: DocNo) {
    let rows = row_of(docno).saturating_sub(row_of(before));
    let sequence = sequence_of(docno);
    put_varint(out, (u128::from(rows) << 1_u32) | u128::from(sequence != 0));
    if sequence != 0 {
        put_varint(out, u128::from(sequence));
    }
}

/// The bytes `put_after` takes of `docno` after `before`.
pub(super) fn after_len(before: DocNo, docno: DocNo) -> usize {
    let rows = row_of(docno).saturating_sub(row_of(before));
    let sequence = sequence_of(docno);
    let head = varint_len((u128::from(rows) << 1_u32) | u128::from(sequence != 0));
    if sequence == 0 { head } else { head.saturating_add(varint_len(u128::from(sequence))) }
}

/// The bytes `value` takes as a variable-length integer.
fn varint_len(value: u128) -> usize {
    let bits = u128::BITS.saturating_sub(value.leading_zeros()).max(1);
    usize::try_from(bits.div_ceil(VARINT_SHIFT)).unwrap_or(usize::MAX)
}

/// The document number at the front of `bytes`, written after `before`
/// by `put_after`, and the rest.
///
/// # Errors
///
/// SQLCODE -916 if it is cut short, or its row is past the last.
pub(super) fn take_after(bytes: &[u8], before: DocNo) -> Result<(DocNo, &[u8])> {
    let (head, rest) = take_varint(bytes)?;
    let rows = u64::try_from(head >> 1_u32).map_err(|_| corrupt())?;
    let row = row_of(before).checked_add(rows).ok_or_else(corrupt)?;
    if head & 1 == 0 {
        return Ok((first_of(row), rest));
    }
    let (sequence, rest) = take_u64(rest)?;
    Ok((numbered(row, sequence), rest))
}

/// Appends `docno` whole, its row and then its sequence.
pub(super) fn put_whole(out: &mut Vec<u8>, docno: DocNo) {
    put_varint(out, u128::from(row_of(docno)));
    put_varint(out, u128::from(sequence_of(docno)));
}

/// The document number at the front of `bytes`, written by `put_whole`,
/// and the rest.
///
/// # Errors
///
/// SQLCODE -916 if it is cut short or either part is past 64 bits.
pub(super) fn take_whole(bytes: &[u8]) -> Result<(DocNo, &[u8])> {
    let (row, rest) = take_u64(bytes)?;
    let (sequence, rest) = take_u64(rest)?;
    Ok((numbered(row, sequence), rest))
}

// Unit tests of numbers by row read back as written, in a block's form
// and whole, and of the least sequence free (RULES.md R-TEST-1, R-TEST-2).
#[cfg(test)]
mod tests;
