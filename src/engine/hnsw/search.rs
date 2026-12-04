//! \[DESIGN\] HNSW search (Malkov and Yashunin, §4, Algorithms 2 and 5). A
//! greedy descent goes through the upper layers to layer 0. Then a
//! best-first search keeps the ef nearest. Tombstones and rows a filter
//! refuses are still waypoints, never results. So a selective filter
//! widens the search instead of ending it early (vector_standard
//! R9.3). A range search expands the frontier until it passes the radius
//! (R9.1).
//!
//! The graph is read through a `Source`, so the metric and the filter run
//! with no lock of the index held (`view`). A walk measures what it
//! reaches by a `Gauge`, which scores a code by the query's measure of
//! codes where the index keeps codes and its codec has one (RULES.md
//! D2790), so no node is decoded.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use super::graph::NONE;
use super::scored::Gauge;
use super::scratch::{Scored, Scratch, Visited, keep};
use super::view::{Source, Step};

/// Whether a node may be a result, by its id and its row if it is live.
pub type Accept<'a> = dyn FnMut(u32, Option<u64>) -> bool + 'a;

/// The node nearest `q` reached greedily on `level` from `from`. Each step
/// is strictly nearer, so the walk ends. A node measured before is not
/// measured again. It was no nearer than the best then, and the best only
/// nears.
fn closest<S: Source>(src: &mut S, gauge: Gauge<'_>, from: Scored, (level, visited): (u8, &mut Visited)) -> Step<Scored> {
    let mut best = from;
    loop {
        let at = best;
        src.hop((at.id, level), visited, gauge, &mut |e, _, distance| {
            let near = Scored { distance, id: e };
            if near < best {
                best = near;
            }
        })?;
        if best.id == at.id {
            return Ok(best);
        }
    }
}

/// The node nearest `q` on layer `level`, descending from `entry` on
/// layer `top`; none if the graph is empty.
///
/// # Errors
///
/// The source's.
pub fn descend<S: Source>(src: &mut S, gauge: Gauge<'_>, (entry, top, level): (u32, u8, u8), s: &mut Scratch) -> Step<Option<Scored>> {
    if entry == NONE {
        return Ok(None);
    }
    let mut best = Scored { distance: src.measure(entry, gauge)?, id: entry };
    s.visited.begin(0);
    s.visited.first(entry);
    let mut at = top;
    while at > level {
        best = closest(src, gauge, best, (at, &mut s.visited))?;
        at = at.saturating_sub(1);
    }
    Ok(Some(best))
}

/// SEARCH-LAYER (Algorithm 2). The `ef` nearest nodes that `accept` takes,
/// on `level`, from `entries`, are left in `s.results`. The caller begins
/// the visited set.
///
/// # Errors
///
/// The source's.
pub fn search_layer<S: Source>(
    src: &mut S,
    gauge: Gauge<'_>,
    (entries, ef, level): (&[Scored], usize, u8),
    s: &mut Scratch,
    accept: &mut Accept<'_>,
) -> Step<()> {
    let Scratch { visited, candidates, results, .. } = s;
    results.clear();
    candidates.clear();
    for e in entries {
        if visited.first(e.id) {
            candidates.push(Reverse(*e));
            if accept(e.id, src.row(e.id)?) {
                keep(results, *e, ef);
            }
        }
    }
    // [DESIGN] (RULES.md D2841) The search stops and a node is passed
    // over by distance alone, as Algorithm 2 has it. Ordered by their ids
    // too, nodes as near as the farthest result but of lower ids would be
    // taken and expanded, so among many equal vectors a search would walk
    // on until it held the lowest ids of the whole layer, and every
    // insertion of such vectors would read all of them.
    while let Some(Reverse(c)) = candidates.pop() {
        if results.len() >= ef && results.peek().is_some_and(|far| c.distance.total_cmp(&far.distance).is_gt()) {
            break;
        }
        src.hop((c.id, level), visited, gauge, &mut |e, row, distance| {
            let near = Scored { distance, id: e };
            if results.len() >= ef && results.peek().is_some_and(|far| near.distance.total_cmp(&far.distance).is_ge()) {
                return;
            }
            candidates.push(Reverse(near));
            if accept(e, row) {
                keep(results, near, ef);
            }
        })?;
    }
    Ok(())
}

/// K-NN-SEARCH (Algorithm 5). The `k` nearest nodes that `accept` takes,
/// searching with `ef`, are left nearest first in `s.chosen`.
///
/// # Errors
///
/// The source's.
pub fn knn<S: Source>(src: &mut S, gauge: Gauge<'_>, (k, ef): (usize, usize), s: &mut Scratch, accept: &mut Accept<'_>) -> Step<()> {
    s.chosen.clear();
    let (entry, top) = src.entry()?;
    let Some(start) = descend(src, gauge, (entry, top, 0), s)? else { return Ok(()) };
    s.visited.begin(0);
    search_layer(src, gauge, (&[start], ef.max(k), 0), s, accept)?;
    s.chosen.extend(s.results.drain());
    s.chosen.sort_unstable();
    s.chosen.truncate(k);
    Ok(())
}

/// Every node that `accept` takes within `radius` of `q`, left nearest
/// first in `s.chosen`. It is a best-first expansion from layer 0's entry.
/// It stops once its nearest unexpanded node is past the radius, after at
/// least `ef` expansions to reach the radius's region. Each candidate
/// carries its row, read with it, so taking it reads the graph no more.
///
/// # Errors
///
/// The source's.
pub fn range<S: Source>(src: &mut S, gauge: Gauge<'_>, (radius, ef): (f32, usize), s: &mut Scratch, accept: &mut Accept<'_>) -> Step<()> {
    s.chosen.clear();
    let (entry, top) = src.entry()?;
    let Some(start) = descend(src, gauge, (entry, top, 0), s)? else { return Ok(()) };
    let Scratch { visited, chosen, .. } = s;
    visited.begin(0);
    visited.first(start.id);
    let mut candidates = BinaryHeap::new();
    candidates.push(Reverse((start, src.row(start.id)?)));
    let mut expanded = 0_usize;
    while let Some(Reverse((c, row))) = candidates.pop() {
        if c.distance > radius && expanded >= ef {
            break;
        }
        expanded = expanded.saturating_add(1);
        if c.distance <= radius && accept(c.id, row) {
            chosen.push(c);
        }
        src.hop((c.id, 0), visited, gauge, &mut |e, live, distance| candidates.push(Reverse((Scored { distance, id: e }, live))))?;
    }
    chosen.sort_unstable();
    Ok(())
}
