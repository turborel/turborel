//! \[DESIGN\] (RULES.md D560) A tree of the states of a set function over
//! the rows of a partition, as rows (`aggregate.rs`) or as vectors
//! (`batched/states.rs`). Its leaves are from its size on, a power of
//! two, each the state of a row. Each node before them is the merge of
//! its two children, read in place, or the one child there is, and none
//! of no rows. A frame's value is the merge of the few states covering
//! each of its ranges, first to last, into a new accumulator.

use super::aggregate::fresh;
use super::frame::{EMPTY, Ranges};
use crate::error::Result;
use crate::exec::broken;
use crate::functions::Accumulator;
use crate::logical::AggCall;
use crate::value::Value;

/// The bytes a node of a tree of states takes in memory beside its state,
/// near enough.
const NODE_BYTES: usize = size_of::<Option<Node>>();

/// The most levels a tree of states has, one more than the bits of a
/// place.
const MOST_LEVELS: usize = 65;

/// A node of a tree of states, the state of the rows below it, and
/// whether any of their arguments was null, left out.
#[derive(Clone)]
pub(super) struct Node {
    state: Vec<u8>,
    nulls: bool,
}

/// A tree of states, its leaves from `size` on.
pub(super) struct Tree {
    nodes: Vec<Option<Node>>,
    size: usize,
}

/// The tree of the states of `call` over `len` rows, each leaf's the
/// state of an accumulator `leaf` fed its row and whether that row's
/// argument was null. None if its state cannot be written, or the tree
/// passes `bytes`.
///
/// # Errors
///
/// `leaf`'s, or the set function's, merging states.
pub(super) fn tree(
    call: &AggCall,
    len: usize,
    bytes: usize,
    leaf: &mut dyn FnMut(&mut dyn Accumulator, usize) -> Result<bool>,
) -> Result<Option<Tree>> {
    if !fresh(call).write_state(&mut Vec::new()) {
        return Ok(None);
    }
    let size = len.checked_next_power_of_two().ok_or_else(|| broken("a partition too large for a tree of states"))?;
    let Some(mut held) = NODE_BYTES.checked_mul(size.saturating_mul(2)).filter(|&b| b <= bytes) else { return Ok(None) };
    let mut nodes: Vec<Option<Node>> = vec![None; size.saturating_mul(2)];
    for place in 0..len {
        let mut acc = fresh(call);
        let nulls = leaf(acc.as_mut(), place)?;
        let node = written(acc.as_ref(), nulls)?;
        held = held.saturating_add(node.state.len());
        if held > bytes {
            return Ok(None);
        }
        *nodes.get_mut(size.saturating_add(place)).ok_or_else(|| broken("a tree of states has no leaf of a row"))? = Some(node);
    }
    for at in (1..size).rev() {
        let child = |c: usize| nodes.get(c).and_then(Option::as_ref);
        let node = joined(call, (child(at.saturating_mul(2)), child(at.saturating_mul(2).saturating_add(1))))?;
        held = held.saturating_add(node.as_ref().map_or(0, |n| n.state.len()));
        if held > bytes {
            return Ok(None);
        }
        *nodes.get_mut(at).ok_or_else(|| broken("a tree of states has no node of its place"))? = node;
    }
    Ok(Some(Tree { nodes, size }))
}

/// The state of `acc`, which left out a null if `nulls`.
fn written(acc: &dyn Accumulator, nulls: bool) -> Result<Node> {
    let mut state = Vec::new();
    if !acc.write_state(&mut state) {
        return Err(broken("a set function's state was written once and not again"));
    }
    Ok(Node { state, nulls })
}

/// The node of two children, first then second, of `call`: the merge of
/// their states, the one there is, or none.
fn joined(call: &AggCall, children: (Option<&Node>, Option<&Node>)) -> Result<Option<Node>> {
    match children {
        (None, None) => Ok(None),
        (Some(one), None) | (None, Some(one)) => Ok(Some(one.clone())),
        (Some(first), Some(second)) => {
            let mut acc = fresh(call);
            acc.merge(&first.state)?;
            acc.merge(&second.state)?;
            written(acc.as_ref(), first.nulls || second.nulls).map(Some)
        }
    }
}

impl Tree {
    /// The value of `call` over the ranges of `frame`, the states covering
    /// each range merged first to last into a new accumulator, and whether
    /// it left out a null.
    ///
    /// # Errors
    ///
    /// The set function's, merging states or finishing.
    pub(super) fn merged(&self, call: &AggCall, frame: &Ranges) -> Result<(Value, bool)> {
        let (mut acc, mut nulls) = (fresh(call), false);
        for &(from, to) in frame.iter().filter(|r| **r != EMPTY) {
            let mut take = |at: usize| -> Result<()> {
                if let Some(node) = self.nodes.get(at).ok_or_else(|| broken("a tree of states has no node of its place"))? {
                    acc.merge(&node.state)?;
                    nulls |= node.nulls;
                }
                Ok(())
            };
            let (mut low, mut high) = (from.saturating_add(self.size), to.saturating_add(self.size));
            let (mut later, mut count) = ([0_usize; MOST_LEVELS], 0_usize);
            while low < high {
                if low & 1 == 1 {
                    take(low)?;
                    low = low.saturating_add(1);
                }
                if high & 1 == 1 {
                    high = high.saturating_sub(1);
                    *later.get_mut(count).ok_or_else(|| broken("a tree of states deeper than a place has bits"))? = high;
                    count = count.saturating_add(1);
                }
                (low, high) = (low >> 1_u32, high >> 1_u32);
            }
            later.get(..count).unwrap_or_default().iter().rev().try_for_each(|&at| take(at))?;
        }
        Ok((acc.finish()?, nulls))
    }
}
