//! \[DESIGN\] Deletion repair, beyond Malkov and Yashunin, who define none.
//! A tombstone stays a waypoint until maintenance. Maintenance gives each
//! live node that links to one new links. They are chosen by the heuristic
//! of Algorithm 4 from its live neighbours and the tombstones' live
//! neighbours, so the paths through the tombstone survive it. Then the
//! graph is made again of its live nodes alone, renumbered.

use super::graph::{Graph, NONE, slot};
use std::collections::VecDeque;
use std::mem::take;

use super::insert::{Build, measured, select};
use super::measure::Metric;
use super::scratch::Scratch;
use super::view::{Owned, Source};

impl Graph {
    /// Gives every live node linking to a tombstone new links.
    pub fn repair(&mut self, metric: &Metric, build: &Build, s: &mut Scratch) {
        let n = u32::try_from(self.len()).unwrap_or(NONE);
        for p in 0..n {
            if !self.is_live(p) {
                continue;
            }
            let top = self.level(p).unwrap_or(0);
            for level in 0..=top {
                if self.links(p, level).any(|e| !self.is_live(e)) {
                    self.relink(metric, (p, level), build, s);
                }
            }
        }
    }

    /// Node `p`'s links on `level` chosen again from its live neighbours
    /// and its tombstoned neighbours' live neighbours.
    fn relink(&mut self, metric: &Metric, (p, level): (u32, u8), build: &Build, s: &mut Scratch) {
        s.visited.begin(self.len());
        s.visited.first(p);
        s.ids.clear();
        for e in self.links(p, level) {
            let through: Vec<u32> = if self.is_live(e) { Vec::new() } else { self.links(e, level).collect() };
            for c in std::iter::once(e).chain(through) {
                if self.is_live(c) && s.visited.first(c) {
                    s.ids.push(c);
                }
            }
        }
        let mut base = take(&mut s.base);
        let mut src = Owned::new(self, take(&mut s.owned));
        // A direct read never halts, as it takes no lock and sees no epoch.
        let _ = src.node(p, &mut base).and_then(|_| src.vectors(&s.ids, &mut s.vecs));
        measured(metric, &base, self.dims, s);
        let _ = select(&mut src, metric, &base, (level, build, true), s);
        s.owned = src.done();
        s.base = base;
        s.spare.clear();
        s.spare.extend(s.chosen.iter().map(|c| c.id));
        let mut ids = take(&mut s.spare);
        // A live node let go of keeps its last incoming edge (D97); one
        // with no place left is linked again by `reattach`.
        let before: Vec<u32> = self.links(p, level).collect();
        let (changed, _) = self.shelter((p, level, None), &before, true, &mut ids);
        self.set_links_kept(p, level, &ids, if changed { None } else { s.known });
        s.spare = ids;
    }

    /// The graph of its live nodes alone, renumbered in order, with links
    /// to tombstones dropped. Its entry is the old one if live, else a live
    /// node of the highest layer.
    pub fn compacted(&self) -> Graph {
        let mut out = Graph::new(self.dims, (self.m, self.m0), self.codec().cloned());
        let mut renumbered = vec![NONE; self.len()];
        let (mut buf, mut code) = (vec![0.0_f32; self.dims], Vec::new());
        for (old, new) in (0..u32::try_from(self.len()).unwrap_or(NONE)).filter(|id| self.is_live(*id)).zip(0..NONE) {
            let row = (self.row(old), self.hash(old), self.count_of(old));
            let level = self.level(old).unwrap_or(0);
            match self.code(old) {
                Some(kept) => out.push_code(row, level, &kept, &mut buf),
                None => out.push(row, level, self.vector(old, (&mut code, &mut buf))),
            };
            if let Some(mark) = renumbered.get_mut(slot(old)) {
                *mark = new;
            }
        }
        let mut ids = Vec::new();
        for (old, new) in renumbered.iter().enumerate().filter(|(_, new)| **new != NONE) {
            let old = u32::try_from(old).unwrap_or(NONE);
            for level in 0..=self.level(old).unwrap_or(0) {
                ids.clear();
                ids.extend(self.links(old, level).filter_map(|e| renumbered.get(slot(e)).copied().filter(|n| *n != NONE)));
                out.set_links(*new, level, &ids);
            }
        }
        let entry = renumbered.get(slot(self.entry())).copied().filter(|n| *n != NONE).or_else(|| out.highest()).unwrap_or(NONE);
        out.set_entry(entry, out.level(entry).unwrap_or(0));
        out.reattach();
        out
    }

    /// \[DESIGN\] Links each node that no path from the entry reaches on
    /// layer 0 from one that is reached (RULES.md D97). The parent is one
    /// of its own neighbours, else the entry. If the parent's list is full,
    /// the link takes the place of the last node in it that another list
    /// also holds. A tombstone's repair may leave such a node, as its lists
    /// drop the tombstones' edges. Two nodes let go of by others' lists may
    /// hold only each other. It works round after round, as a node linked
    /// again leads to others.
    fn reattach(&mut self) {
        let mut seen = Vec::new();
        let mut queue = VecDeque::new();
        for _ in 0..REATTACH_ROUNDS {
            self.reached(&mut seen, &mut queue);
            let mut moved = false;
            for u in (0..u32::try_from(self.len()).unwrap_or(NONE)).filter(|u| !seen.get(slot(*u)).copied().unwrap_or(true)) {
                moved |= self.adopt(u, &seen);
            }
            if !moved {
                return;
            }
        }
    }

    /// Marks in `seen` each node a path from the entry reaches on layer 0.
    fn reached(&self, seen: &mut Vec<bool>, queue: &mut VecDeque<u32>) {
        seen.clear();
        seen.resize(self.len(), false);
        queue.clear();
        queue.push_back(self.entry());
        while let Some(id) = queue.pop_front() {
            let Some(at) = seen.get_mut(slot(id)).filter(|s| !**s) else { continue };
            *at = true;
            queue.extend(self.links(id, 0));
        }
    }

    /// Links node `u` from a node `seen` marks. Gives whether one had a
    /// place.
    fn adopt(&mut self, u: u32, seen: &[bool]) -> bool {
        let parents: Vec<u32> = self.links(u, 0).chain(std::iter::once(self.entry())).collect();
        for y in parents.into_iter().filter(|y| seen.get(slot(*y)).copied().unwrap_or(false)) {
            let mut ids: Vec<u32> = self.links(y, 0).collect();
            if ids.len() >= self.m0 {
                let Some(at) = ids.iter().rposition(|v| self.incoming(*v) > 1) else { continue };
                ids.remove(at);
            }
            ids.push(u);
            self.set_links(y, 0, &ids);
            return true;
        }
        false
    }

    /// A node of the highest layer, the first such.
    fn highest(&self) -> Option<u32> {
        let (at, _) = self.levels().into_iter().enumerate().max_by_key(|(at, level)| (*level, std::cmp::Reverse(*at)))?;
        u32::try_from(at).ok()
    }
}

/// \[DESIGN\] The most rounds `Graph::reattach` links nodes again in. A node
/// cut off is linked in the round after the one that reaches a neighbour of
/// it. Chains of more than a few are not met, so 16 bounds the work. A node
/// left over is linked at the next maintenance.
const REATTACH_ROUNDS: usize = 16;
