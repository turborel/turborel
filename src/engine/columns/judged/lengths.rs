//! \[DESIGN\] (RULES.md D1267) A comparison with the empty string judged
//! of the octet lengths of a column the scan gives measured. Such a
//! column is given late with its values' lengths and no text
//! (`rows/frozen/batches/measured.rs`), and the one conjunct a scan is
//! told of it compares it unpadded with the empty string, as a
//! collation of NO PAD that orders strings as their octets do compares
//! them [ISO/IEC 9075-2:2023 §4.3.2] (D1183). A string's octets order
//! against none as its octet length does against 0, so the conjunct is
//! judged of the lengths the scan reads of the run's chunks
//! (`scan/lengths.rs`). The lengths of a run judged of every row are
//! held for the run's batch (`prepared/lengths.rs`), so the chunks are
//! read for their lengths once, as a column decoded to be judged is
//! handed on as its batch's.
//!
//! \[DESIGN\] (RULES.md D1319) Where the column's group keeps a lengths
//! lane the same conjunct is judged of the lane for any reader, the
//! column measured or not, as the lane is read as integers are and the
//! text is then decoded of the rows kept alone. The lane's bounds prove
//! the conjunct of a whole run where no value of its parts is empty, or
//! every one is (`proved`), and the run is then judged of nothing.
//!
//! \[DESIGN\] (RULES.md D1375) A run judged whole reads its column's lane
//! as a run of a column of integers is read, each chunk's lengths at once
//! and kept as runs where the chunk keeps them so. It judges them as a
//! comparison of integers with 0 is judged, once a run or by the kernel
//! over the vector. No list of the run's places is made, no length is
//! read at a place, and no row is judged alone. The lengths of a column
//! measured are still held for its batch. A run asked of some of its
//! rows, and a conjunct true of a null, are judged of the lengths at
//! their places.
//!
//! \[DESIGN\] (RULES.md D1430) Of a column not measured, whose lengths
//! are not handed on, a run whose lane's chunks keep their lengths as
//! runs, or as one value, with no null among its rows is judged of the
//! runs themselves (`lane_kept`), each run's length compared once and its
//! rows kept as a range, no length written for a row.

use super::super::group::{Group, Seal};
use super::super::scan::{Reading, lane_kept, lane_of_run, octets_at};
use super::Pred;
use super::proved::{every, every_part};
use crate::error::Result;
use crate::kernels::Kernels;
use crate::storage::{Conjunct, Ints};
use crate::value::{CompOp, DataType, Decimal, Value};

/// \[DESIGN\] (RULES.md D1267) The rows of `given`, places from `from`,
/// or of all of the run `from` to `to` of `group`, that `pred` keeps of
/// a column of type `t` the scan gives measured, if it compares the
/// column unpadded with the empty string, a null as the conjunct is
/// true of a null. None of any other conjunct or column, or if a chunk
/// gives no lengths, and the conjunct is then judged of the texts.
///
/// # Errors
///
/// As reading a chunk.
pub(super) fn kept<S: Seal>(
    group: &Group,
    (pages, prepared): Reading<'_, '_, S>,
    (pred, t): (&Pred, &DataType),
    (from, to): (u32, u32),
    given: Option<&[u32]>,
) -> Result<Option<Vec<u32>>> {
    let Some(op) = emptied(pred) else { return Ok(None) };
    let measured = prepared.measures(pred.column);
    // Only a column measured, or one whose group keeps its lengths, is judged so (RULES.md D1319).
    if !measured && group.lane(pred.column).is_none() {
        return Ok(None);
    }
    // A whole run reads its lane whole, its lengths held for its batch if
    // the column is measured (RULES.md D1375).
    if given.is_none() && !pred.of_null {
        // A column not measured is judged of the lane's runs, no length
        // written (RULES.md D1430).
        let keeps = |length: i64| op.holds(length.cmp(&0));
        if !measured && let Some(kept) = lane_kept(group, (pages, &mut *prepared), pred.column, (from, to), &keeps)? {
            return Ok(Some(kept));
        }
        let kernels = pages.kernels;
        if let Some(lengths) = lane_of_run(group, (pages, &mut *prepared), pred.column, (from, to))? {
            let kept = kept_of_lane(&lengths, op, kernels);
            if measured {
                prepared.hold_lengths(pred.column, (from, to), lengths);
            }
            return Ok(Some(kept));
        }
    }
    let all = super::rows(usize::try_from(to.saturating_sub(from)).unwrap_or(0), given);
    let positions: Vec<u32> = all.iter().map(|&r| from.saturating_add(r)).collect();
    let Some(lengths) = octets_at(group, (pages, &mut *prepared), (pred.column, t), &positions)? else { return Ok(None) };
    let keeps = |n: usize| if lengths.is_null(n) { pred.of_null } else { lengths.units.get(n).is_some_and(|l| op.holds(l.cmp(&0))) };
    let kept = all.iter().enumerate().filter(|(n, _)| keeps(*n)).map(|(_, &r)| r).collect();
    if given.is_none() && prepared.measures(pred.column) {
        prepared.hold_lengths(pred.column, (from, to), lengths);
    }
    Ok(Some(kept))
}

/// \[DESIGN\] (RULES.md D1375) The rows of a run, places from its first,
/// whose octet length `lengths` gives, as the lane holds them, compares
/// with 0 as `op` asks, a null's row never. It is judged once a run where
/// the lane keeps its lengths as runs (`Ints::kept_by_runs`), and by the
/// kernel that judges a vector of integers if not.
fn kept_of_lane(lengths: &Ints, op: CompOp, kernels: &dyn Kernels) -> Vec<u32> {
    if let Some(kept) = lengths.kept_by_runs(None, |length| op.holds(length.cmp(&0))) {
        return kept;
    }
    let mut kept = Vec::new();
    kernels.select_i64(&lengths.units, (op, 0), (lengths.nulls.as_ref(), None), &mut kept);
    kept
}

/// The operator of `pred` if it compares its column unpadded with the
/// empty string, which is the comparison of the column's octet length
/// with 0.
fn emptied(pred: &Pred) -> Option<CompOp> {
    let Conjunct::Unpadded { op, octets, .. } = &pred.conjunct else { return None };
    octets.is_empty().then_some(*op)
}

/// \[DESIGN\] (RULES.md D1319) Whether `pred`, a comparison of its column
/// with the empty string, is true of every row the run `from` to `to`
/// of `group` gives, by the bounds of the parts of the column's lengths
/// lane. That holds where there is no null among them and their least and
/// greatest lengths compare with 0 as the conjunct asks (`proved::every`,
/// RULES.md D1293). It is false of any other conjunct, and of a group
/// with no lane of the column.
pub(super) fn proved(group: &Group, pred: &Pred, (from, to): (u32, u32)) -> bool {
    let (Some(op), Some(lane)) = (emptied(pred), group.lane(pred.column)) else { return false };
    let none = Value::Exact(Decimal::new(0, 0));
    every_part(lane, (from, to), &|part| every(op, part, &none))
}

// Unit tests of the conjunct judged of lengths and of what is held of a
// run, and the fixture a scan's tests of octets share (RULES.md R-TEST-1,
// R-TEST-10).
#[cfg(test)]
pub(super) mod tests;
