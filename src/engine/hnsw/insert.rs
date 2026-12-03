//! \[DESIGN\] HNSW insertion (Malkov and Yashunin, §4, Algorithm 1) and its
//! neighbour selection by heuristic (Algorithm 4). A candidate is kept only
//! if it is nearer the base than every neighbour kept before it, so the
//! links reach out in different directions. extendCandidates adds the
//! candidates' own neighbours first. keepPrunedConnections fills the list
//! up to its most from those set aside.
//!
//! An insertion is planned and then published (R-ERR-4, `view`). Every
//! layer's search and selection read the graph through a `Source`, with no
//! lock held as the metric runs. Then the node is appended, its lists are
//! written, and its back edges where they fit, each list under its own
//! node's lock (RULES.md D1567). A neighbour whose list is full has it
//! chosen again the same way. The list is read, selected with no lock
//! held, and written only if it is still as read, under its node's lock.

use std::mem::take;

use super::graph::Graph;
use super::linked::{self, Pending};
use super::measure::Metric;
use super::scored::Gauge;
use super::scratch::{Planned, Scored, Scratch};
use super::search::{descend, search_layer};
use super::stripe::Stripes;
use super::view::{Source, Step};

/// How neighbours are chosen as nodes are linked.
#[derive(Debug, Clone, Copy)]
pub struct Build {
    /// efConstruction, the candidates an insertion searches for.
    pub ef_construction: usize,
    /// extendCandidates.
    pub extend: bool,
    /// keepPrunedConnections.
    pub keep_pruned: bool,
    /// M, the most neighbours a node keeps on an upper layer.
    pub m: usize,
    /// M0, the most it keeps on layer 0.
    pub m0: usize,
}

impl Build {
    /// The most neighbours a node keeps on `level`, M0 on layer 0 and M
    /// above.
    pub fn most(&self, level: u8) -> usize {
        if level == 0 { self.m0 } else { self.m }
    }
}

/// The `at`th vector of `vecs`, `dims` each.
#[inline]
fn vector_at(vecs: &[f32], dims: usize, at: usize) -> &[f32] {
    vecs.get(at.saturating_mul(dims)..at.saturating_add(1).saturating_mul(dims)).unwrap_or_default()
}

/// SELECT-NEIGHBORS-HEURISTIC (Algorithm 4). The candidates are in
/// `s.chosen`, sorted nearest `base` first. Those kept are left in
/// `s.chosen`, and how many the heuristic kept goes in `s.known`. If
/// `fetched`, `s.vecs` holds their vectors already, found by `s.place`.
///
/// # Errors
///
/// The source's.
pub fn select<S: Source>(
    src: &mut S,
    metric: &Metric,
    base: &[f32],
    (level, build, fetched): (u8, &Build, bool),
    s: &mut Scratch,
) -> Step<()> {
    if build.extend {
        extend(src, metric, base, level, s)?;
    }
    if build.extend || !fetched {
        s.ids.clear();
        s.ids.extend(s.chosen.iter().map(|c| c.id));
        src.vectors(&s.ids, &mut s.vecs)?;
        s.place.clear();
        s.place.extend(0..s.chosen.len());
    }
    heuristic(metric, (src.dims(), build.most(level), build.keep_pruned), s);
    Ok(())
}

/// The heuristic's choice itself, over vectors fetched. Each pair is
/// measured at most once. A candidate is measured against each neighbour
/// kept, until one is nearer it than the base is.
fn heuristic(metric: &Metric, (dims, most, keep_pruned): (usize, usize, bool), s: &mut Scratch) {
    let Scratch { chosen, kept, pruned, vecs, place, kept_at, known, .. } = s;
    kept.clear();
    pruned.clear();
    kept_at.clear();
    for (e, at) in chosen.iter().zip(place.iter()) {
        if kept.len() >= most {
            break;
        }
        let ve = vector_at(vecs, dims, *at);
        if kept_at.iter().all(|r| metric.distance(ve, vector_at(vecs, dims, *r)) > e.distance) {
            kept.push(*e);
            kept_at.push(*at);
        } else {
            pruned.push(*e);
        }
    }
    *known = Some(kept.len());
    if keep_pruned {
        let room = most.saturating_sub(kept.len());
        kept.extend(pruned.iter().take(room));
    }
    std::mem::swap(chosen, kept);
}

/// extendCandidates. Each candidate's neighbours on `level` join them.
fn extend<S: Source>(src: &mut S, metric: &Metric, base: &[f32], level: u8, s: &mut Scratch) -> Step<()> {
    let Scratch { visited, chosen, .. } = s;
    visited.begin(0);
    for c in chosen.iter() {
        visited.first(c.id);
    }
    let count = chosen.len();
    let gauge = Gauge::full(metric, metric.probe(base));
    for at in 0..count {
        let Some(c) = chosen.get(at).copied() else { break };
        src.hop((c.id, level), visited, gauge, &mut |e, _, distance| chosen.push(Scored { distance, id: e }))?;
    }
    chosen.sort_unstable();
    Ok(())
}

/// INSERT (Algorithm 1), planned. The lists of a node of `q` up to layer
/// `level` go in `s.plan`, top layer first, chosen by searching from the
/// entry. Gives the entry searched from, `NONE` if the graph was empty.
///
/// # Errors
///
/// The source's.
pub fn plan<S: Source>(src: &mut S, metric: &Metric, (q, level): (&[f32], u8), build: &Build, s: &mut Scratch) -> Step<u32> {
    let mut plan = take(&mut s.plan);
    plan.clear();
    let mut entries = take(&mut s.entries);
    let planned = src.entry().and_then(|(entry, top)| {
        layers(src, (metric, q, level), (entry, top, build), s, (&mut entries, &mut plan))?;
        Ok(entry)
    });
    s.plan = plan;
    s.entries = entries;
    planned
}

/// The layers of `plan`, from the lower of `level` and `top` down, each
/// searched from `entries`, the layer above's nearest.
fn layers<S: Source>(
    src: &mut S,
    (metric, q, level): (&Metric, &[f32], u8),
    (entry, top, build): (u32, u8, &Build),
    s: &mut Scratch,
    (entries, plan): (&mut Vec<Scored>, &mut Vec<Planned>),
) -> Step<()> {
    // An insert measures decoded vectors, as the graph was always linked
    // by them, so its links do not follow a coarser measure of codes.
    let gauge = Gauge::full(metric, metric.probe(q));
    let Some(start) = descend(src, gauge, (entry, top, level), s)? else { return Ok(()) };
    entries.clear();
    entries.push(start);
    let mut at = level.min(top);
    loop {
        s.visited.begin(0);
        search_layer(src, gauge, (entries, build.ef_construction, at), s, &mut |_, _| true)?;
        s.chosen.clear();
        s.chosen.extend(s.results.drain());
        s.chosen.sort_unstable();
        entries.clear();
        entries.extend_from_slice(&s.chosen);
        select(src, metric, q, (at, build, false), s)?;
        plan.push((at, s.chosen.iter().map(|c| c.id).collect(), s.known));
        let Some(below) = at.checked_sub(1) else { break };
        at = below;
    }
    Ok(())
}

impl Graph {
    /// Publishes an insertion planned in `s.plan` into a graph nothing else
    /// sees. It adds the node of `row` and `hash`, up to layer `level`, of
    /// `vector`, with its lists and with its back edges where they fit.
    /// Those that do not fit are left in `s.over`. It makes the node the
    /// entry if it is the first or tops the others.
    pub fn publish(&mut self, (row, hash, level): (u64, u64, u8), vector: &[f32], s: &mut Scratch) -> u32 {
        let id = self.push((row, hash, 1), level, vector);
        self.link_new(id, (None, None), s);
        if level > self.top() {
            self.set_entry(id, level);
        }
        id
    }

    /// Links node `id`, just appended, by the lists planned in `s.plan`,
    /// and adds its back edges where they fit. Those that do not fit are
    /// left in `s.over`. Each list is written under its node's lock of
    /// `stripes`, for a graph others share, and its delta pushed to
    /// `pending` under it (RULES.md D1584). It calls no plug-in.
    pub fn link_new(&self, id: u32, (stripes, pending): (Option<&Stripes>, Option<&Pending>), s: &mut Scratch) {
        s.over.clear();
        {
            let _own = stripes.and_then(|l| l.of(id));
            for (at, ids, kept) in &s.plan {
                self.set_links_kept(id, *at, ids, *kept);
                if let Some(p) = pending {
                    p.push(&linked::list(self, id, *at));
                }
            }
        }
        for (at, ids, _) in &s.plan {
            for &e in ids {
                let _theirs = stripes.and_then(|l| l.of(e));
                let pushed = self.push_link(e, *at, id);
                if let (true, Some(p)) = (pushed, pending) {
                    p.push(&linked::added((e, *at, id)));
                }
                if !pushed {
                    s.over.push((e, *at));
                }
            }
        }
        self.changed();
    }

    /// Makes node `e`'s list on `level` the ids of `s.chosen`, chosen again
    /// with `new` among the candidates, if the list is still `s.before`.
    /// Gives whether it was. The choice is first sheltered
    /// (`Graph::shelter`, RULES.md D97), so it lets go of no node's last
    /// incoming edge on layer 0. A node it must let go of all the same is
    /// linked from `new`. For a graph others share, `e`'s list is read and
    /// written under its lock of `stripes`, and `new`'s after it is let go,
    /// so no writer holds two. Each list's delta is pushed to `pending`
    /// under its lock (RULES.md D1584).
    pub fn apply(
        &self,
        (e, level, new): (u32, u8, u32),
        (stripes, pending): (Option<&Stripes>, Option<&Pending>),
        s: &mut Scratch,
    ) -> bool {
        let homeless = {
            let _theirs = stripes.and_then(|l| l.of(e));
            if !self.links(e, level).eq(s.before.iter().copied()) {
                return false;
            }
            s.spare.clear();
            s.spare.extend(s.chosen.iter().map(|c| c.id));
            let mut spare = take(&mut s.spare);
            let (changed, homeless) = self.shelter((e, level, Some(new)), &s.before, false, &mut spare);
            self.set_links_kept(e, level, &spare, if changed { None } else { s.known });
            if let Some(p) = pending {
                p.push(&super::pruned::pruned(self, (e, level), &s.before));
            }
            s.spare = spare;
            homeless
        };
        for x in homeless {
            let _own = stripes.and_then(|l| l.of(new));
            self.foster(new, x);
            if let Some(p) = pending {
                p.push(&linked::list(self, new, 0));
            }
        }
        self.changed();
        true
    }
}

/// The candidates `s.ids`, their vectors in `s.vecs`, measured from
/// `base` and sorted nearest first into `s.chosen`, each one's vector
/// found by `s.place`.
pub fn measured(metric: &Metric, base: &[f32], dims: usize, s: &mut Scratch) {
    let Scratch { ids, vecs, chosen, place, pairs, .. } = s;
    pairs.clear();
    pairs.extend(ids.iter().enumerate().map(|(at, n)| (Scored { distance: metric.distance(base, vector_at(vecs, dims, at)), id: *n }, at)));
    // The ids are distinct, so the order is total.
    pairs.sort_unstable_by_key(|p| p.0);
    chosen.clear();
    place.clear();
    for (c, at) in pairs.iter() {
        chosen.push(*c);
        place.push(*at);
    }
}

/// Chooses node `e`'s list on `level` again by the heuristic, from its
/// neighbours and `new`, into `s.chosen`; the list read, in `s.before`.
///
/// # Errors
///
/// The source's.
pub fn reselect<S: Source>(src: &mut S, metric: &Metric, (e, level, new): (u32, u8, u32), build: &Build, s: &mut Scratch) -> Step<()> {
    let mut before = take(&mut s.before);
    let mut base = take(&mut s.base);
    let chosen =
        src.links((e, level), &mut before).and_then(|kept| choose(src, metric, (&mut base, &before, kept), ((e, level, new), build), s));
    s.base = base;
    s.before = before;
    chosen
}

/// `reselect` from the list read, `before`, measured from `base`, its
/// first `kept` those the heuristic kept, if known.
fn choose<S: Source>(
    src: &mut S,
    metric: &Metric,
    (base, before, kept): (&mut Vec<f32>, &[u32], Option<usize>),
    ((e, level, new), build): ((u32, u8, u32), &Build),
    s: &mut Scratch,
) -> Step<()> {
    s.chosen.clear();
    s.known = None;
    if before.contains(&new) {
        s.chosen.extend(before.iter().map(|id| Scored { distance: 0.0, id: *id }));
        s.known = kept;
        return Ok(());
    }
    src.node(e, base)?;
    s.ids.clear();
    s.ids.extend(before.iter().chain(std::iter::once(&new)));
    src.vectors(&s.ids, &mut s.vecs)?;
    let most = build.most(level);
    let full = before.len() >= most;
    if let Some(k) = kept.filter(|_| full && !build.extend)
        && unkept(metric, (base, before, k), (new, most, build.keep_pruned), s)
    {
        return Ok(());
    }
    measured(metric, base, src.dims(), s);
    if !full {
        // Room again, as another change shrank the list. The new node is
        // added, and nothing is let go.
        return Ok(());
    }
    select(src, metric, base, (level, build, true), s)
}

/// The heuristic's choice of a full list `before` and `new`, if `new` is
/// one it sets aside, worked out from what the list keeps. `before`'s first
/// `k` were kept and the rest set aside, each nearest `base` first. The
/// heuristic weighs candidates nearest first, each against those kept
/// before it. So one set aside changes no other's lot, and the choice is
/// the list with `new` among those set aside, less the farthest of them
/// past the room. It so measures `new` against the kept nearer than it,
/// and the base against as many of the list as place it, not every pair.
/// Gives whether `new` was set aside, the choice then in `s.chosen`.
/// `s.vecs` holds `before`'s vectors and then `new`'s.
fn unkept(
    metric: &Metric,
    (base, before, k): (&[f32], &[u32], usize),
    (new, most, keep_pruned): (u32, usize, bool),
    s: &mut Scratch,
) -> bool {
    let dims = base.len();
    let vx = vector_at(&s.vecs, dims, before.len());
    let x = Scored { distance: metric.distance(base, vx), id: new };
    let mut nearer = 0_usize;
    let mut set_aside = false;
    for (at, r) in before.iter().enumerate().take(k) {
        let vr = vector_at(&s.vecs, dims, at);
        if (Scored { distance: metric.distance(base, vr), id: *r }) > x {
            break;
        }
        nearer = nearer.saturating_add(1);
        if metric.distance(vx, vr) <= x.distance {
            set_aside = true;
            break;
        }
    }
    if nearer >= most {
        // The heuristic stops at its most kept before it weighs `new`.
        s.chosen.extend(before.iter().map(|id| Scored { distance: 0.0, id: *id }));
        s.known = Some(k);
        return true;
    }
    if !set_aside {
        return false;
    }
    let room = if keep_pruned { most.saturating_sub(k) } else { 0 };
    let mut aside = before.iter().enumerate().skip(k);
    let mut placed = false;
    s.chosen.extend(before.iter().take(k).map(|id| Scored { distance: 0.0, id: *id }));
    while s.chosen.len() < k.saturating_add(room) {
        let next = if placed { None } else { aside.clone().next() };
        let take_x = match next {
            Some((at, p)) => Scored { distance: metric.distance(base, vector_at(&s.vecs, dims, at)), id: *p } > x,
            None => !placed,
        };
        if take_x {
            placed = true;
            s.chosen.push(x);
        } else if let Some((_, p)) = aside.next() {
            s.chosen.push(Scored { distance: 0.0, id: *p });
        } else {
            break;
        }
    }
    s.known = Some(k);
    true
}
