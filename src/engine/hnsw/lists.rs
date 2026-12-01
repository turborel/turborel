//! \[DESIGN\] The shelter of a node's last incoming edge on layer 0 (RULES.md
//! D97). A list chosen again by the heuristic may let go of a node that no
//! other list leads to, which no search would then reach. `shelter` keeps
//! such a node in the list, and `foster` links it from elsewhere. Both read
//! the lists of other nodes, which writers beside them may be changing
//! (RULES.md D1567). A count read mid-change errs by one edge at most, and
//! sheltering one node more or less keeps every invariant of the graph.

use super::graph::Graph;

impl Graph {
    /// \[DESIGN\] Keeps every node's last incoming edge on layer 0 (RULES.md
    /// D97). Node `e`'s list `before` is chosen again as `ids`, nearest
    /// first, and `new` is a candidate it did not hold. A candidate let go
    /// of that no other list leads to stays in place of the farthest
    /// candidate chosen that another list leads to. `new` is weighed first.
    /// A tombstone stays too, unless `live_only`. An edge from one of the
    /// candidate's own neighbours does not count, as it leads only from the
    /// candidate's own reach, and a pair could be cut off together. Gives
    /// whether `ids` changed, and the candidates no place was left for,
    /// which the caller links from elsewhere. Upper layers lead down to
    /// layer 0, which holds every node, so their lists are not held.
    pub fn shelter(
        &self,
        (e, level, new): (u32, u8, Option<u32>),
        before: &[u32],
        live_only: bool,
        ids: &mut Vec<u32>,
    ) -> (bool, Vec<u32>) {
        let mut homeless = Vec::new();
        if level != 0 {
            return (false, homeless);
        }
        let mut changed = false;
        for x in new.iter().chain(before).copied() {
            if ids.contains(&x) || self.spare_edges(x, e, before.contains(&x)) > 0 || (live_only && !self.is_live(x)) {
                continue;
            }
            if ids.len() >= self.m0 {
                let Some(at) = ids.iter().rposition(|v| self.spare_edges(*v, e, before.contains(v)) > 0) else {
                    homeless.push(x);
                    continue;
                };
                ids.remove(at);
            }
            ids.push(x);
            changed = true;
        }
        (changed, homeless)
    }

    /// Links node `x` from node `from` on layer 0, in place of the
    /// farthest of its list another list leads to, if full (D97). A writer
    /// beside others holds `from`'s lock.
    pub fn foster(&self, from: u32, x: u32) {
        let mut ids: Vec<u32> = self.links(from, 0).collect();
        if from == x || ids.contains(&x) {
            return;
        }
        if ids.len() >= self.m0 {
            let Some(at) = ids.iter().rposition(|v| self.spare_edges(*v, from, true) > 0) else { return };
            ids.remove(at);
        }
        ids.push(x);
        self.set_links(from, 0, &ids);
    }

    /// The edges on layer 0 into node `x` but from node `e`, whose list
    /// holds it if `held`, and from its own neighbours.
    fn spare_edges(&self, x: u32, e: u32, held: bool) -> u32 {
        let mutual = self.links(x, 0).filter(|y| *y != e && self.links(*y, 0).any(|z| z == x)).count();
        self.incoming(x).saturating_sub(u32::from(held)).saturating_sub(u32::try_from(mutual).unwrap_or(u32::MAX))
    }
}
