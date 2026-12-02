//! \[TOOL\] The search for the cyclic anomalies (RULES.md D1885). For each
//! class the graph keeps the edges the class is made of, and Tarjan's
//! algorithm (R. Tarjan, "Depth-First Search and Linear Graph
//! Algorithms", SIAM J. Comput. 1972) finds its strongly connected
//! components in time linear in the graph. A cycle lies within one, so a
//! history with none of more than one transaction is done with at once.
//! Otherwise a breadth-first search from the head of an edge of the
//! class's own kind back to its tail, within the component, gives the
//! shortest cycle through that edge. Of the first few such edges the
//! shortest cycle is kept, so a report is short.
//!
//! G0 is a cycle of write-write edges. G1c has a write-read edge and no
//! read-write one. G-single has exactly one read-write edge, the rest
//! write-write or write-read. G2 has two read-write edges at least.

use super::anomaly::{Anomaly, Class, Kind};
use super::graph::{Arc, Built};
use super::levels;

/// The most edges of a class a cycle is looked for through. A few give a
/// short cycle, and a history with a cycle seldom needs more than one.
const TRIES: usize = 32;

/// Unvisited, in Tarjan's numbering.
const UNSEEN: usize = usize::MAX;

/// The cyclic anomalies of `built`, one of each class found, its cycle the
/// shortest found. If `strict`, an edge is kept only where its reader's
/// level excludes the class (`levels::kept`).
pub(super) fn search(built: &Built<'_>, strict: bool) -> Vec<Anomaly> {
    let mut found = Vec::new();
    for class in [Class::G0, Class::G1c, Class::GSingle, Class::G2] {
        if let Some(cycle) = shortest(built, class, strict) {
            let places: Vec<usize> = cycle.iter().map(|e| built.edges[*e].from).collect();
            let level = cycle.iter().map(|e| built.edges[*e].level).max().unwrap_or(super::Level::ReadUncommitted);
            let edges = cycle.iter().map(|e| built.edge(&built.edges[*e])).collect();
            let note = format!("transactions {} depend on each other in a cycle", names(built, &places));
            found.push(built.anomaly(class, (level, &places), edges, note));
        }
    }
    found
}

/// The transactions at `places`, by number.
fn names(built: &Built<'_>, places: &[usize]) -> String {
    places.iter().map(|p| format!("T{}", built.history.txns[*p].id)).collect::<Vec<_>>().join(", ")
}

/// Whether `arc` is kept at all for `class`.
fn kept(arc: &Arc, class: Class, strict: bool) -> bool {
    !strict || levels::kept(arc.kind, arc.level, class)
}

/// Whether `arc` is of the kind `class` is looked for through.
fn special(arc: &Arc, class: Class) -> bool {
    match class {
        Class::G0 => arc.kind == Kind::WriteWrite,
        Class::G1c => arc.kind == Kind::WriteRead,
        Class::GSingle | Class::G2 => arc.kind == Kind::ReadWrite,
        Class::G1a | Class::G1b | Class::Garbage | Class::Duplicate | Class::Incompatible | Class::Total => false,
    }
}

/// Whether `arc` may lie on the rest of a cycle of `class`.
fn on_path(arc: &Arc, class: Class) -> bool {
    match arc.kind {
        Kind::WriteWrite => true,
        Kind::WriteRead => class != Class::G0,
        Kind::ReadWrite => class == Class::G2,
    }
}

/// The shortest cycle of `class` found, as edges in order.
fn shortest(built: &Built<'_>, class: Class, strict: bool) -> Option<Vec<usize>> {
    let edges = &built.edges;
    let usable: Vec<bool> = edges.iter().map(|a| kept(a, class, strict) && (on_path(a, class) || special(a, class))).collect();
    let mut out = vec![Vec::new(); built.history.txns.len()];
    for (e, arc) in edges.iter().enumerate().filter(|(e, _)| usable[*e]) {
        out[arc.from].push(e);
    }
    let component = Tarjan::components(&out, edges);
    let need = usize::from(class == Class::G2);
    let mut best: Option<Vec<usize>> = None;
    let heads = edges.iter().enumerate().filter(|(e, a)| usable[*e] && special(a, class) && component[a.from] == component[a.to]);
    for (e, arc) in heads.take(TRIES) {
        let walk = Walk { built, class, out: &out, component: &component, need };
        if let Some(rest) = walk.back(arc.to, arc.from) {
            let cycle: Vec<usize> = std::iter::once(e).chain(rest).collect();
            if best.as_ref().is_none_or(|b| cycle.len() < b.len()) {
                best = Some(cycle);
            }
        }
    }
    best
}

/// A breadth-first search for the rest of a cycle.
struct Walk<'w, 'h> {
    built: &'w Built<'h>,
    class: Class,
    out: &'w [Vec<usize>],
    component: &'w [usize],
    /// How many more edges of the class's own kind the rest must hold.
    need: usize,
}

impl Walk<'_, '_> {
    /// The shortest path of edges on the class's path from `from` to `to`,
    /// within their component, holding `need` edges of the class's kind.
    /// A state is a transaction and how many such edges led to it, up to
    /// `need`.
    fn back(&self, from: usize, to: usize) -> Option<Vec<usize>> {
        let width = self.need + 1;
        let start = from * width;
        let mut came: Vec<Option<(usize, usize)>> = vec![None; self.out.len() * width];
        let mut queue = std::collections::VecDeque::from([start]);
        let goal = to * width + self.need;
        while let Some(state) = queue.pop_front() {
            if state == goal {
                return Some(self.path(&came, start, goal));
            }
            let (at, count) = (state / width, state % width);
            for &e in &self.out[at] {
                let arc = &self.built.edges[e];
                if !on_path(arc, self.class) || self.component[arc.to] != self.component[from] {
                    continue;
                }
                let counted = (count + usize::from(special(arc, self.class))).min(self.need);
                let next = arc.to * width + counted;
                if next != start && came[next].is_none() {
                    came[next] = Some((state, e));
                    queue.push_back(next);
                }
            }
        }
        None
    }

    /// The edges from `start` to `goal`, read back from `came`.
    fn path(&self, came: &[Option<(usize, usize)>], start: usize, goal: usize) -> Vec<usize> {
        let mut edges = Vec::new();
        let mut at = goal;
        while at != start {
            let Some((before, e)) = came[at] else { break };
            edges.push(e);
            at = before;
        }
        edges.reverse();
        edges
    }
}

/// Tarjan's strongly connected components, without recursion, so a long
/// chain of transactions takes no stack.
struct Tarjan<'a> {
    out: &'a [Vec<usize>],
    edges: &'a [Arc],
    index: Vec<usize>,
    low: Vec<usize>,
    stacked: Vec<bool>,
    stack: Vec<usize>,
    component: Vec<usize>,
    next: usize,
    components: usize,
}

impl<'a> Tarjan<'a> {
    /// Each transaction's component, numbered.
    fn components(out: &'a [Vec<usize>], edges: &'a [Arc]) -> Vec<usize> {
        let n = out.len();
        let mut t = Tarjan {
            out,
            edges,
            index: vec![UNSEEN; n],
            low: vec![0; n],
            stacked: vec![false; n],
            stack: Vec::new(),
            component: vec![UNSEEN; n],
            next: 0,
            components: 0,
        };
        for root in 0..n {
            if t.index[root] == UNSEEN {
                t.visit(root);
            }
        }
        t.component
    }

    /// Numbers `v` and puts it on the stack.
    fn enter(&mut self, v: usize) {
        self.index[v] = self.next;
        self.low[v] = self.next;
        self.next += 1;
        self.stack.push(v);
        self.stacked[v] = true;
    }

    /// The search from `root`, each frame a transaction and its next edge.
    fn visit(&mut self, root: usize) {
        self.enter(root);
        let mut frames = vec![(root, 0_usize)];
        while let Some((v, at)) = frames.last().copied() {
            if let Some(&e) = self.out[v].get(at) {
                if let Some(frame) = frames.last_mut() {
                    frame.1 += 1;
                }
                let w = self.edges[e].to;
                if self.index[w] == UNSEEN {
                    self.enter(w);
                    frames.push((w, 0));
                } else if self.stacked[w] {
                    self.low[v] = self.low[v].min(self.index[w]);
                }
                continue;
            }
            frames.pop();
            if let Some(&(u, _)) = frames.last() {
                self.low[u] = self.low[u].min(self.low[v]);
            }
            if self.low[v] == self.index[v] {
                self.close(v);
            }
        }
    }

    /// Pops the component whose root is `v`.
    fn close(&mut self, v: usize) {
        while let Some(w) = self.stack.pop() {
            self.stacked[w] = false;
            self.component[w] = self.components;
            if w == v {
                break;
            }
        }
        self.components += 1;
    }
}
