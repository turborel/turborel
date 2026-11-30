//! [ISO/IEC 9075-2:2023 §7.15 GR5, §10.9 GR] A set function no vector of
//! numbers computes, over each frame of a partition held as vectors, as
//! `aggregate.rs` computes it row after row (RULES.md D560). Of a frame
//! that only grows, one accumulator is fed the rows its end passes,
//! finished for each row. Of a set function whose state can be written, a
//! segment tree of states is built while it fits its bytes
//! (`window/states.rs`), each frame the merge of a few states for each of
//! its ranges, first to last. Else each frame is fed to a new
//! accumulator. A frame alike to the row before it gives the value it
//! gave.

use super::lanes::{Built, Lane};
use super::sets::{Frames, fresh};
use crate::error::Result;
use crate::exec::window::frame::Ranges;
use crate::exec::window::states;
use crate::functions::Accumulator;
use crate::logical::AggCall;
use crate::value::Value;

/// Adds to `out` the value of `call` over each of `frames`, its argument
/// `lane`, none of COUNT(*), a tree of states held if it fits `bytes`, and
/// returns whether one left out a null.
///
/// # Errors
///
/// The set function's, taking a value or finishing.
pub(in crate::exec::window) fn generic(
    call: &AggCall,
    lane: Option<&Lane>,
    (frames, grows): Frames<'_>,
    bytes: usize,
    out: &mut Built,
) -> Result<bool> {
    let mut left_out = false;
    let mut last: Option<(Ranges, Value)> = None;
    let tree = if grows { None } else { states::tree(call, frames.len(), bytes, &mut |acc, at| take(acc, lane, at))? };
    let (mut acc, mut fed) = (fresh(call), 0_usize);
    for frame in frames {
        if let Some((_, value)) = last.as_ref().filter(|(before, _)| before == frame) {
            out.push(value.clone());
            continue;
        }
        let value = if grows {
            let to = frame.first().map_or(0, |r| r.1);
            while fed < to {
                left_out |= take(acc.as_mut(), lane, fed)?;
                fed = fed.saturating_add(1);
            }
            acc.finish()?
        } else if let Some(tree) = &tree {
            let (value, nulls) = tree.merged(call, frame)?;
            left_out |= nulls;
            value
        } else {
            let mut each = fresh(call);
            for &(from, to) in frame {
                for at in from..to {
                    left_out |= take(each.as_mut(), lane, at)?;
                }
            }
            each.finish()?
        };
        out.push(value.clone());
        last = Some((*frame, value));
    }
    Ok(left_out)
}

/// [ISO/IEC 9075:1992 §6.5 GR1b] Feeds `acc` the `at`th argument of
/// `lane`, a row of COUNT(*) if none, nothing if null, and returns whether
/// it was null.
fn take(acc: &mut dyn Accumulator, lane: Option<&Lane>, at: usize) -> Result<bool> {
    let Some(lane) = lane else {
        acc.update(&Value::Null)?;
        return Ok(false);
    };
    if lane.is_null(at) {
        return Ok(true);
    }
    acc.update(&lane.value(at))?;
    Ok(false)
}
