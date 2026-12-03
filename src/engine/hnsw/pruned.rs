//! \[DESIGN\] (RULES.md D1584) A list pruned, as its log holds it. A back
//! edge into a full list chooses the list again, and the ids it keeps stay
//! in the order the list held them, mostly. Such a list is logged as what
//! changed: a bitmap of the ids it kept of the list before, and each id it
//! took in, with its place. The checks of the list before and after, each
//! the low half of the XXH3 of its ids and, after, of its count kept, say
//! which list it applies to. A
//! copy holding the list after passes over it, so it is applied once. A
//! copy holding the list before applies it. A copy holding neither holds a
//! list its primary never held, and the delta tells so, as its graph can
//! no longer follow. A list whose kept ids changed their order, or that
//! had none before, is logged whole (`linked::list`).

use super::chain::{corrupt, put_varint};
use super::graph::Graph;
use crate::engine::linked::{Bytes, step, stepped};
use crate::error::Result;
use crate::hash::xxhash::xxh3_64;

/// A list pruned: its node, layer, kept count plus one (0 if not known),
/// the length and check of the list before, the check of the list after,
/// a bitmap of the ids kept, and each id taken in, with its place.
pub(super) const PRUNED: u8 = 9;

/// The bits of a list's kept marks a byte holds.
const BYTE_BITS: usize = 8;

/// What applying a pruned list found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// The list after, so it is passed over.
    After,
    /// The list before, so it is applied.
    Before,
    /// Neither, so the copy cannot follow.
    Neither,
}

/// The check of `ids`, the low half of the XXH3 of their bytes.
pub(super) fn check(ids: &[u32]) -> [u8; 4] {
    let bytes: Vec<u8> = ids.iter().flat_map(|id| id.to_le_bytes()).collect();
    low_half(&bytes)
}

/// The check of `ids` and the count of them kept, `kept`, if known.
pub(super) fn kept_check(ids: &[u32], kept: Option<usize>) -> [u8; 4] {
    let mut bytes: Vec<u8> = ids.iter().flat_map(|id| id.to_le_bytes()).collect();
    let plus_one = kept.map_or(0, |k| u64::try_from(k).unwrap_or(u64::MAX).saturating_add(1));
    bytes.extend_from_slice(&plus_one.to_le_bytes());
    low_half(&bytes)
}

/// The low half of the XXH3 of `bytes`.
fn low_half(bytes: &[u8]) -> [u8; 4] {
    let [a, b, c, d, ..] = xxh3_64(bytes).to_le_bytes();
    [a, b, c, d]
}

/// The delta of node `id`'s list on `level` as `graph` holds it now,
/// pruned from `before`: a pruned list if each id it kept stays in
/// `before`'s order, else the list whole.
pub fn pruned(graph: &Graph, (id, level): (u32, u8), before: &[u32]) -> Vec<u8> {
    let now: Vec<u32> = graph.links(id, level).collect();
    let in_order = before.iter().filter(|e| now.contains(e)).eq(now.iter().filter(|e| before.contains(e)));
    if before.is_empty() || !in_order {
        return super::linked::list(graph, id, level);
    }
    let mut d = vec![PRUNED];
    put_varint(&mut d, u64::from(id));
    d.push(level);
    let kept = graph.kept(id, level).map(|k| k.min(now.len()));
    put_varint(&mut d, kept.map_or(0, |k| u64::try_from(k).unwrap_or(0).saturating_add(1)));
    put_varint(&mut d, u64::try_from(before.len()).unwrap_or(0));
    d.extend_from_slice(&check(before));
    d.extend_from_slice(&kept_check(&now, kept));
    for eight in before.chunks(BYTE_BITS) {
        d.push(eight.iter().rev().fold(0_u8, |bits, e| bits.wrapping_shl(1) | u8::from(now.contains(e))));
    }
    let taken: Vec<(usize, u32)> = now.iter().copied().enumerate().filter(|(_, e)| !before.contains(e)).collect();
    put_varint(&mut d, u64::try_from(taken.len()).unwrap_or(0));
    let mut last = 0_u32;
    for (at, e) in taken {
        put_varint(&mut d, u64::try_from(at).unwrap_or(0));
        put_varint(&mut d, step(last, e));
        last = e;
    }
    d
}

/// Applies the pruned list `b` holds, the rest of its delta, to `graph`,
/// unless the list is the list after. Gives which list it found.
///
/// # Errors
///
/// SQLCODE -916 for a malformed delta, one naming a node the graph lacks,
/// or one whose list after is not what its checks say.
pub fn apply(graph: &Graph, b: &mut Bytes<'_>) -> Result<Found> {
    let (id, level) = (b.id()?, b.u8()?);
    super::linked::known(graph, id)?;
    let kept = usize::try_from(b.varint()?).map_err(|_| corrupt("a kept count is too large"))?.checked_sub(1);
    let most = graph.most(level);
    let len = usize::try_from(b.varint()?).ok().filter(|n| *n <= most).ok_or_else(|| corrupt("a list is too long"))?;
    let (was, after): ([u8; 4], [u8; 4]) = (four(b)?, four(b)?);
    let bits = b.take(len.div_ceil(BYTE_BITS))?;
    let n = usize::try_from(b.varint()?).ok().filter(|n| *n <= most).ok_or_else(|| corrupt("a list takes in too many"))?;
    let mut taken = Vec::with_capacity(n);
    let mut last = 0_u32;
    for _ in 0..n {
        let at = usize::try_from(b.varint()?).map_err(|_| corrupt("a place is out of range"))?;
        last = stepped(last, b.varint()?).ok_or_else(|| corrupt("a neighbour names no node"))?;
        super::linked::known(graph, last)?;
        taken.push((at, last));
    }
    if graph.level(id).is_none_or(|top| top < level) {
        return Err(corrupt("a list is out of its node's range"));
    }
    let held: Vec<u32> = graph.links(id, level).collect();
    let found = found((&held, graph.kept(id, level).map(|k| k.min(held.len()))), (len, was, after));
    if found == Found::Before {
        let ids = rebuilt(&held, bits, &taken)?;
        if kept_check(&ids, kept) != after || kept.is_some_and(|k| k > ids.len()) || ids.len() > most {
            return Err(corrupt("a pruned list is not the list its checks name"));
        }
        graph.set_links_kept(id, level, &ids, kept);
    }
    Ok(found)
}

/// Which list `held` is, with its count kept, of a delta pruning one of
/// `len` ids checked `was` to one checked `after` with its count kept. A
/// list of the ids after, its count kept another, is not the list after.
pub(super) fn found((held, kept): (&[u32], Option<usize>), (len, was, after): (usize, [u8; 4], [u8; 4])) -> Found {
    if kept_check(held, kept) == after {
        Found::After
    } else if held.len() == len && check(held) == was {
        Found::Before
    } else {
        Found::Neither
    }
}

/// The ids of `held` that `bits` keep, with each of `taken` put in at its
/// place.
fn rebuilt(held: &[u32], bits: &[u8], taken: &[(usize, u32)]) -> Result<Vec<u32>> {
    let bit = |i: usize| {
        let (at, shift) = (i.checked_div(BYTE_BITS).unwrap_or(0), u32::try_from(i.checked_rem(BYTE_BITS).unwrap_or(0)).unwrap_or(0));
        bits.get(at).is_some_and(|byte| byte.wrapping_shr(shift) & 1 == 1)
    };
    let kept = held.iter().enumerate().filter(|(i, _)| bit(*i));
    let mut ids: Vec<u32> = kept.map(|(_, e)| *e).collect();
    for &(at, e) in taken {
        if at > ids.len() {
            return Err(corrupt("a place is past its list"));
        }
        ids.insert(at, e);
    }
    Ok(ids)
}

/// The next four bytes of `b`.
fn four(b: &mut Bytes<'_>) -> Result<[u8; 4]> {
    b.take(4)?.try_into().map_err(|_| corrupt("a check is cut short"))
}
