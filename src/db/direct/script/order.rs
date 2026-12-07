//! \[EXTENSION\] The order of a script's statements (RULES.md D4163). The
//! phases come in turn, and within each a statement comes after every
//! statement of its phase that defines a name it needs. That is a
//! topological sort of the graph whose edges go from what defines a name
//! to what needs it, by A. B. Kahn's algorithm ("Topological sorting of
//! large networks", Communications of the ACM 5(11), 1962). Of the
//! statements ready, the one added first comes first, so the script is
//! the same for the same definitions.
//!
//! A statement that needs a name a later phase defines goes to that
//! phase, as a grant on a graph does, so no statement comes before what
//! it needs. A name defined in an earlier phase, or by no statement, as
//! one of a schema not scripted or one built in, is needed by nothing
//! here. A
//! foreign key is added by its own ALTER TABLE after the tables, so two
//! tables that reference each other make no cycle (D4166). A cycle left,
//! which no definition the catalog holds should make, is broken at the
//! statement of it added first, and the script is written whole.

use std::collections::{BTreeSet, HashMap};

use super::{Item, Phase, Space};
use crate::catalog::QualifiedName;

/// `items` in the order the script runs them.
pub(super) fn ordered(mut items: Vec<Item>) -> Vec<Item> {
    lifted(&mut items);
    // A stable sort keeps the order added within each phase.
    items.sort_by_key(|i| i.phase);
    let mut out = Vec::with_capacity(items.len());
    let mut rest = items.into_iter().peekable();
    while let Some(first) = rest.next() {
        let phase: Phase = first.phase;
        let mut group = vec![first];
        while let Some(next) = rest.next_if(|i| i.phase == phase) {
            group.push(next);
        }
        out.extend(sorted(group));
    }
    out
}

/// `items`, each in the latest phase of those of the statements that
/// define a name it needs, if that is later than its own. Each round
/// lifts what the last lifted, so a chain of needs as long as the
/// statements are many is the longest it walks.
fn lifted(items: &mut [Item]) {
    for _ in 0..=items.len() {
        let mut definer: HashMap<(Space, &QualifiedName), Phase> = HashMap::new();
        for item in items.iter() {
            for (space, name) in &item.defines {
                let phase = definer.entry((*space, name)).or_insert(item.phase);
                *phase = (*phase).max(item.phase);
            }
        }
        let wanted: Vec<Phase> = items
            .iter()
            .map(|item| item.needs.iter().filter_map(|(s, n)| definer.get(&(*s, n)).copied()).fold(item.phase, Phase::max))
            .collect();
        let mut moved = false;
        for (item, phase) in items.iter_mut().zip(wanted) {
            moved |= phase != item.phase;
            item.phase = phase;
        }
        if !moved {
            return;
        }
    }
}

/// `group`, the statements of one phase, sorted by Kahn's algorithm.
fn sorted(group: Vec<Item>) -> Vec<Item> {
    let mut definer: HashMap<(Space, &QualifiedName), usize> = HashMap::new();
    for (i, item) in group.iter().enumerate() {
        for (space, name) in &item.defines {
            definer.entry((*space, name)).or_insert(i);
        }
    }
    let mut after: Vec<Vec<usize>> = vec![Vec::new(); group.len()];
    let mut waiting: Vec<usize> = vec![0; group.len()];
    for (j, item) in group.iter().enumerate() {
        let mut from: Vec<usize> = item.needs.iter().filter_map(|(space, name)| definer.get(&(*space, name)).copied()).collect();
        from.sort_unstable();
        from.dedup();
        for i in from.into_iter().filter(|&i| i != j) {
            if let (Some(edges), Some(count)) = (after.get_mut(i), waiting.get_mut(j)) {
                edges.push(j);
                *count = count.saturating_add(1);
            }
        }
    }
    let order = kahn(&after, waiting);
    let mut slots: Vec<Option<Item>> = group.into_iter().map(Some).collect();
    order.into_iter().filter_map(|i| slots.get_mut(i).and_then(Option::take)).collect()
}

/// The nodes `0..after.len()` in topological order, `after` each node's
/// successors and `waiting` each node's count of predecessors. Of those
/// ready the least comes first. While none is ready, as in a cycle, the
/// least node left comes next.
fn kahn(after: &[Vec<usize>], mut waiting: Vec<usize>) -> Vec<usize> {
    let mut ready: BTreeSet<usize> = waiting.iter().enumerate().filter(|(_, n)| **n == 0).map(|(i, _)| i).collect();
    let mut left: BTreeSet<usize> = (0..after.len()).collect();
    let mut order = Vec::with_capacity(after.len());
    while let Some(next) = ready.pop_first().or_else(|| left.first().copied()) {
        if !left.remove(&next) {
            continue;
        }
        order.push(next);
        for &j in after.get(next).map(Vec::as_slice).unwrap_or_default() {
            if let Some(count) = waiting.get_mut(j) {
                *count = count.saturating_sub(1);
                if *count == 0 && left.contains(&j) {
                    ready.insert(j);
                }
            }
        }
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A table `name` of schema S, needing the tables `needs`.
    fn table(name: &str, needs: &[&str]) -> Item {
        let qn = |n: &str| QualifiedName { auth: "S".to_owned(), ident: n.to_owned() };
        let item = Item::new(Phase::Before, "TABLE", name.to_owned()).defining(Space::Relation, &qn(name));
        item.needing_all(needs.iter().map(|n| (Space::Relation, qn(n))))
    }

    /// The statements of `items` in the order `ordered` gives.
    fn texts(items: Vec<Item>) -> Vec<String> {
        ordered(items).into_iter().map(|i| i.sql).collect()
    }

    /// Verifies: [EXTENSION] RULES.md D4163. A statement comes after those
    /// that define what it needs, the first added first among those ready.
    #[test]
    fn needs_come_first() {
        let items = vec![table("V", &["B", "A"]), table("B", &["A"]), table("A", &[]), table("C", &[])];
        assert_eq!(texts(items), ["A", "B", "V", "C"]);
    }

    /// Verifies: [EXTENSION] RULES.md D4163. The phases come in turn,
    /// whatever was added first, and a need of an earlier phase is met.
    #[test]
    fn phases_come_in_turn() {
        let mut late = table("L", &["E"]);
        late.phase = Phase::After;
        let items = vec![late, table("E", &[])];
        assert_eq!(texts(items), ["E", "L"]);
    }

    /// Verifies: [EXTENSION] RULES.md D4163. A statement needing what a
    /// later phase defines goes to that phase, after it.
    #[test]
    fn a_need_of_a_later_phase_lifts_its_statement() {
        let mut late = table("L", &[]);
        late.phase = Phase::After;
        let items = vec![table("G", &["L"]), late, table("E", &[])];
        assert_eq!(texts(items), ["E", "L", "G"]);
    }

    /// Verifies: [EXTENSION] RULES.md D4163. A cycle is broken at its
    /// statement added first, and every statement is written once.
    #[test]
    fn a_cycle_is_broken() {
        let items = vec![table("X", &["Y"]), table("Y", &["X"]), table("Z", &["Y"])];
        assert_eq!(texts(items), ["X", "Y", "Z"]);
    }

    /// Verifies: [EXTENSION] RULES.md D4163. A statement needing itself,
    /// or a name no statement defines, waits for nothing.
    #[test]
    fn unmet_needs_wait_for_nothing() {
        let items = vec![table("A", &["A", "Q"]), table("B", &[])];
        assert_eq!(texts(items), ["A", "B"]);
    }
}
