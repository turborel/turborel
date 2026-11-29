//! [ISO/IEC 9075-2:2023 §7.15 GR5, §10.9 GR] A set function over each
//! row's window frame in a partition, computed the cheapest of four ways.
//! A frame that only grows, from the partition's first row with nothing
//! left out, feeds one accumulator the rows its end passes, finished for
//! each row. That is the frame of no ORDER BY, or of one with no framing
//! clause, and the only one a DISTINCT set function has [§9.23 SR8d], its
//! values taken kept in a bag that spills (`exec/work.rs`). Otherwise a
//! set function whose state can be written (`Accumulator::write_state`)
//! is given a tree of states, each the merge of its two children's, built
//! only while it fits the bytes it may hold, so each frame is the merge of
//! at most a few states for each of its ranges, merged first to last.
//! COUNT(DISTINCT ...) over a frame that moves counts the values of the
//! last frame's rows, adding and taking away the rows each frame gains and
//! loses (`aggregate/sliding.rs`). Of any other, each frame's rows are fed
//! to a new accumulator. A frame alike to the row before it gives the value
//! it gave.

mod sliding;

use std::slice;

use self::sliding::Sliding;
use super::frame::{Bounds, Partition, Ranges};
use super::reader::Reader;
use super::states::{self, Tree};
use crate::error::Result;
use crate::exec::broken;
use crate::exec::work::{Bag, Work};
use crate::functions::Accumulator;
use crate::lexer::kw;
use crate::logical::AggCall;
use crate::spill::norm_row;
use crate::value::Value;

/// A set function over each row's frame in a partition.
pub(in crate::exec) struct Framed<'a> {
    call: &'a AggCall,
    /// Where its argument is among a row's values.
    slot: usize,
    way: Way,
    /// The last frame and the value and nulls of it.
    last: Option<(Ranges, Value, bool)>,
}

/// How the frames are computed.
enum Way {
    /// One accumulator fed the rows up to the frame's end, and how many it
    /// was fed, the nulls it left out, and the values it took if DISTINCT.
    Growing { acc: Box<dyn Accumulator>, fed: usize, nulls: bool, seen: Option<Box<Bag>>, reader: Reader },
    /// A tree of states.
    Tree(Tree),
    /// Each frame fed to a new accumulator.
    Each(Reader),
    /// COUNT(DISTINCT ...) of the values of the last frame's rows counted.
    Sliding(Box<Sliding>),
}

impl<'a> Framed<'a> {
    /// `call` over the frames `bounds` finds of `part`, its argument at
    /// `slot`, a tree of states built if it fits in `bytes`, a DISTINCT
    /// one's values or their counts kept in `work`.
    ///
    /// # Errors
    ///
    /// The spill area's, reading `part`, or the set function's.
    pub(in crate::exec) fn new(
        call: &'a AggCall,
        (bounds, slot): (&Bounds, usize),
        part: &mut Partition,
        bytes: usize,
        work: &Work,
    ) -> Result<Framed<'a>> {
        let way = if bounds.grows() {
            let seen = call.distinct.then(|| Box::new(Bag::new(work.another())));
            Way::Growing { acc: fresh(call), fed: 0, nulls: false, seen, reader: Reader::default() }
        } else if call.distinct {
            // [ISO/IEC 9075-2:2023 §9.23 SR8d ii] COUNT alone, of DISTINCT
            // set functions, is over a frame that moves (T627).
            if call.func.0.name() != kw::COUNT {
                return Err(broken("a DISTINCT set function but COUNT over a frame that moves"));
            }
            Way::Sliding(Box::new(Sliding::new(work)))
        } else {
            match tree(call, slot, part, bytes)? {
                Some(tree) => Way::Tree(tree),
                None => Way::Each(Reader::default()),
            }
        };
        Ok(Framed { call, slot, way, last: None })
    }

    /// Its value over `frame`, the frame of the current row, and whether it
    /// left out a null, those of the frame of the row before if alike.
    ///
    /// # Errors
    ///
    /// The spill area's, reading `part`, or the set function's, taking a
    /// value or finishing.
    pub(in crate::exec) fn value(&mut self, frame: Ranges, part: &mut Partition) -> Result<(Value, bool)> {
        if let Some((last, value, nulls)) = &self.last
            && *last == frame
        {
            return Ok((value.clone(), *nulls));
        }
        let (call, slot) = (self.call, self.slot);
        let (value, nulls) = match &mut self.way {
            Way::Growing { acc, fed, nulls, seen, reader } => {
                let to = frame.first().map_or(0, |r| r.1);
                while *fed < to {
                    let row = reader.get(&mut part.keys, *fed)?;
                    if admitted(call, slot, &row.values)? {
                        take(acc.as_mut(), argument(call, slot, &row.values)?, (nulls, seen.as_deref_mut()))?;
                    }
                    *fed = fed.saturating_add(1);
                }
                (acc.finish()?, *nulls)
            }
            Way::Tree(tree) => tree.merged(call, &frame)?,
            Way::Each(reader) => each(call, slot, (reader, part), &frame)?,
            Way::Sliding(sliding) => sliding.value((call, slot), &frame, part)?,
        };
        self.last = Some((frame, value.clone(), nulls));
        Ok((value, nulls))
    }
}

/// A new accumulator of `call`, fed nothing.
pub(super) fn fresh(call: &AggCall) -> Box<dyn Accumulator> {
    call.func.0.accumulator(call.result.clone())
}

/// The argument of `call` among a row's `values`, at `slot`, or none for
/// COUNT(*).
fn argument<'v>(call: &AggCall, slot: usize, values: &'v [Value]) -> Result<Option<&'v Value>> {
    if call.arg.is_none() {
        return Ok(None);
    }
    values.get(slot).map(Some).ok_or_else(|| broken("a window's row has no argument of its set function"))
}

/// [ISO/IEC 9075-2:2023 §10.9 GR4] Whether `call` takes a row of
/// `values`, its argument at `slot`. It does unless filtered, or if the value
/// after its argument says its filter is true of the row.
fn admitted(call: &AggCall, slot: usize, values: &[Value]) -> Result<bool> {
    if call.filter.is_none() {
        return Ok(true);
    }
    match values.get(slot.saturating_add(1)) {
        Some(taken) => Ok(matches!(taken, Value::Bool(true))),
        None => Err(broken("a window's row has not whether a filtered set function takes it")),
    }
}

/// [ISO/IEC 9075:1992 §6.5 GR1b, GR4b] Feeds `acc` the argument `arg`, a
/// row of COUNT(*) if none, or nothing if null, `nulls` then set. If
/// DISTINCT, it feeds each value only once, those taken kept in `seen`.
pub(super) fn take(acc: &mut dyn Accumulator, arg: Option<&Value>, (nulls, seen): (&mut bool, Option<&mut Bag>)) -> Result<()> {
    let Some(v) = arg else { return acc.update(&Value::Null) };
    if v.is_null() {
        *nulls = true;
        return Ok(());
    }
    if let Some(seen) = seen
        && !seen.add_new(&norm_row(slice::from_ref(v)))?
    {
        return Ok(());
    }
    acc.update(v)
}

/// The value of `call` over the ranges of `frame`, each of its rows read
/// by `reader` of `part` and fed to a new accumulator, and whether it left
/// out a null.
fn each(call: &AggCall, slot: usize, (reader, part): (&mut Reader, &mut Partition), frame: &Ranges) -> Result<(Value, bool)> {
    let (mut acc, mut nulls) = (fresh(call), false);
    for &(from, to) in frame {
        for place in from..to {
            let row = reader.get(&mut part.keys, place)?;
            if admitted(call, slot, &row.values)? {
                take(acc.as_mut(), argument(call, slot, &row.values)?, (&mut nulls, None))?;
            }
        }
    }
    Ok((acc.finish()?, nulls))
}

/// A tree of the states of `call` over `part`, its argument at `slot`,
/// each leaf's of one row (`states.rs`). None if its state cannot be
/// written, or the tree passes `bytes`.
fn tree(call: &AggCall, slot: usize, part: &mut Partition, bytes: usize) -> Result<Option<Tree>> {
    let (len, mut reader) = (part.len, Reader::default());
    states::tree(call, len, bytes, &mut |acc, place| {
        let row = reader.get(&mut part.keys, place)?;
        let mut nulls = false;
        if admitted(call, slot, &row.values)? {
            take(acc, argument(call, slot, &row.values)?, (&mut nulls, None))?;
        }
        Ok(nulls)
    })
}

// Unit tests of each way a set function's frames are computed against a new
// accumulator fed each frame (RULES.md R-TEST-1, R-TEST-5).
#[cfg(test)]
mod tests;
