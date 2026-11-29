//! \[DESIGN\] A graph pattern's matches [GS §6.4, §7.3] [P1 §6.5]. They
//! are the path bindings of its path patterns, each found by its own
//! search, joined on the singleton variables they share by name, then
//! kept or dropped by the match mode.
//!
//! The match mode is applied after each path pattern's selector, as the
//! final WHERE is. That is an implementation-defined reading. DIFFERENT
//! EDGES and DIFFERENT VERTICES drop a match binding one element at two
//! places, unless one singleton variable binds both, the join that makes
//! them one. A group variable binding one edge twice is a repeat.

use std::collections::HashSet;

use super::binding::PathBinding;
use super::program::{MatchMode, PathPattern, Pattern, VarId, VarKind};
use super::view::ElementId;
use crate::hash::xxhash::{Xxh3Map, Xxh3Set};

/// The bindings of one path pattern.
pub struct PathMatches<'p> {
    /// The path pattern.
    pub pattern: &'p PathPattern,
    /// Its bindings.
    pub bindings: Vec<PathBinding>,
}

/// The singleton bindings of `binding` of `pattern`, by variable name.
fn singletons<'b>(pattern: &'b PathPattern, binding: &PathBinding) -> Vec<(&'b str, ElementId)> {
    pattern.variables.iter().zip(0_u32..).filter_map(|(v, id)| binding.singleton(id).map(|e| (v.name.as_str(), e))).collect()
}

/// The group variables of `pattern`, those within a quantifier that may
/// repeat its body [GS §6.6]. Their places are not joins.
fn group_variables(pattern: &PathPattern) -> HashSet<VarId> {
    let mut out = HashSet::new();
    let mut stack: Vec<(&Pattern, bool)> = vec![(&pattern.pattern, false)];
    while let Some((at, grouped)) = stack.pop() {
        match at {
            Pattern::Vertex(test) | Pattern::Edge(test, _) => out.extend(test.var.filter(|_| grouped)),
            Pattern::Concat(parts) | Pattern::Union(parts) | Pattern::Alternation(parts) => {
                stack.extend(parts.iter().map(|p| (p, grouped)));
            }
            Pattern::Quantified(q) => stack.push((&q.body, grouped || q.max != Some(1))),
            Pattern::Group(g) => stack.push((&g.body, grouped)),
        }
    }
    out
}

/// Whether `new` agrees with itself and with `bound` on every variable
/// name they share.
fn agrees(bound: &[(&str, ElementId)], new: &[(&str, ElementId)]) -> bool {
    new.iter().all(|(name, element)| bound.iter().chain(new).all(|(other, e)| other != name || e == element))
}
/// \[GS §7.3\] Whether `mode` admits the match of `bindings`.
fn admits(mode: MatchMode, bindings: &[(&PathPattern, &PathBinding)]) -> bool {
    let kind = match mode {
        MatchMode::RepeatableElements => return true,
        MatchMode::DifferentEdges => VarKind::Edge,
        MatchMode::DifferentVertices => VarKind::Vertex,
    };
    // Each place of an element of the kind, with the names bound there.
    let mut places: Vec<(ElementId, Vec<&str>)> = Vec::new();
    for (pattern, binding) in bindings {
        let groups = group_variables(pattern);
        let at = binding.elements.iter().zip(&binding.vars).enumerate();
        for (_, (element, vars)) in at.filter(|(i, _)| i.is_multiple_of(2) != (kind == VarKind::Edge)) {
            let singles = vars.iter().filter(|v| !groups.contains(v));
            let names =
                singles.filter_map(|&v| usize::try_from(v).ok().and_then(|v| pattern.variables.get(v))).map(|v| v.name.as_str()).collect();
            places.push((*element, names));
        }
    }
    places.iter().enumerate().all(|(i, (element, names))| {
        places
            .iter()
            .skip(i.saturating_add(1))
            .filter(|(other, _)| other == element)
            .all(|(_, others)| names.iter().any(|n| others.contains(n)))
    })
}

/// The bindings of one path pattern, found by the values of the names
/// that every binding of it and every binding of an earlier one bind. The
/// lists are in the order of the bindings.
struct Index<'p> {
    keys: Vec<&'p str>,
    by_key: Xxh3Map<Vec<ElementId>, Vec<usize>>,
    all: Vec<usize>,
}

impl<'p> Index<'p> {
    /// The index of `singles`, the singletons of each binding of a path
    /// pattern, on `keys`.
    fn of(singles: &[Vec<(&'p str, ElementId)>], keys: Vec<&'p str>) -> Index<'p> {
        let mut by_key: Xxh3Map<Vec<ElementId>, Vec<usize>> = Xxh3Map::default();
        for (i, single) in singles.iter().enumerate() {
            by_key.entry(values(single, &keys)).or_default().push(i);
        }
        Index { keys, by_key, all: (0..singles.len()).collect() }
    }

    /// The bindings that may join `bound`, in order.
    fn candidates(&self, bound: &[(&str, ElementId)]) -> &[usize] {
        if self.keys.is_empty() {
            return &self.all;
        }
        self.by_key.get(&values(bound, &self.keys)).map_or(&[], Vec::as_slice)
    }
}

/// The elements `single` binds to `keys`, in order, each the first bound.
fn values(single: &[(&str, ElementId)], keys: &[&str]) -> Vec<ElementId> {
    keys.iter().filter_map(|k| single.iter().find(|(n, _)| n == k).map(|(_, e)| *e)).collect()
}

/// The names every one of `singles` binds.
fn always<'p>(singles: &[Vec<(&'p str, ElementId)>]) -> Xxh3Set<&'p str> {
    let mut each = singles.iter().map(|s| s.iter().map(|(n, _)| *n).collect::<Xxh3Set<&str>>());
    let first = each.next().unwrap_or_default();
    each.fold(first, |all, names| all.intersection(&names).copied().collect())
}

/// The index of each path pattern, on the names it shares surely with
/// those before it.
fn indexes<'p>(singles: &[Vec<Vec<(&'p str, ElementId)>>]) -> Vec<Index<'p>> {
    let mut before: Xxh3Set<&str> = Xxh3Set::default();
    let mut out = Vec::with_capacity(singles.len());
    for of_path in singles {
        let sure = always(of_path);
        let mut keys: Vec<&str> = sure.iter().copied().filter(|n| before.contains(n)).collect();
        keys.sort_unstable();
        out.push(Index::of(of_path, keys));
        before.extend(sure);
    }
    out
}

/// \[GS §6.4\] The matches of a graph pattern of `paths` under `mode`.
/// Each match is the index of its binding of each path pattern, in the
/// order of the first path pattern's binding, then the second's, and so
/// on. Each path pattern's bindings are joined to the ones chosen before
/// it by a hash of the names they surely share, then checked whole.
pub fn matches(paths: &[PathMatches<'_>], mode: MatchMode) -> Vec<Vec<usize>> {
    let singles: Vec<Vec<Vec<(&str, ElementId)>>> =
        paths.iter().map(|p| p.bindings.iter().map(|b| singletons(p.pattern, b)).collect()).collect();
    let index = indexes(&singles);
    let mut out = Vec::new();
    let mut join = Join { paths, singles: &singles, mode, bound: Vec::new(), choice: Vec::new() };
    join.extend(&index, &mut out);
    out
}

/// A join in progress: the bindings chosen of the first path patterns
/// and the singletons they bind.
struct Join<'a, 'p> {
    paths: &'a [PathMatches<'p>],
    singles: &'a [Vec<Vec<(&'a str, ElementId)>>],
    mode: MatchMode,
    bound: Vec<(&'a str, ElementId)>,
    choice: Vec<usize>,
}

/// A level of a join's walk: the bindings that may join the choices
/// above it, the next to try, and the length of the singletons bound
/// above it.
struct Level {
    candidates: Vec<usize>,
    next: usize,
    mark: usize,
}

impl<'a> Join<'a, '_> {
    /// Adds to `out` every match, walking the choices depth first without
    /// recursion.
    fn extend(&mut self, index: &[Index<'a>], out: &mut Vec<Vec<usize>>) {
        let Some(first) = index.first() else {
            self.finish(out);
            return;
        };
        let mut levels = vec![Level { candidates: first.candidates(&[]).to_vec(), next: 0, mark: 0 }];
        while let Some(depth) = levels.len().checked_sub(1) {
            let Some(level) = levels.get_mut(depth) else { break };
            self.bound.truncate(level.mark);
            self.choice.truncate(depth);
            let Some(&b) = level.candidates.get(level.next) else {
                levels.pop();
                continue;
            };
            level.next = level.next.saturating_add(1);
            let new = self.singles.get(depth).and_then(|s| s.get(b)).map_or(&[][..], Vec::as_slice);
            if !agrees(&self.bound, new) {
                continue;
            }
            self.bound.extend_from_slice(new);
            self.choice.push(b);
            match index.get(depth.saturating_add(1)) {
                Some(after) => levels.push(Level { candidates: after.candidates(&self.bound).to_vec(), next: 0, mark: self.bound.len() }),
                None => self.finish(out),
            }
        }
    }

    /// Adds the full choice to `out` if the match mode admits it.
    fn finish(&self, out: &mut Vec<Vec<usize>>) {
        let chosen: Vec<(&PathPattern, &PathBinding)> =
            self.paths.iter().zip(&self.choice).filter_map(|(p, &c)| p.bindings.get(c).map(|b| (p.pattern, b))).collect();
        if admits(self.mode, &chosen) {
            out.push(self.choice.clone());
        }
    }
}
