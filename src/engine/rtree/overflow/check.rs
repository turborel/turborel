//! \[DESIGN\] What a test checks of a tree's duplicated rectangles, built
//! for tests and the feature `test-hooks` alone (RULES.md D1529, D2752).
//! Each rectangle has at most one entry standing for overflow rows, whose
//! count of rows is the rows its generation holds. One without such an
//! entry has no more ordinary entries than the threshold, and one with it
//! has no more than the threshold beside it.

use std::collections::BTreeMap;

use super::super::RTree;
use super::super::scan::Walk;
use crate::error::Result;

/// A rectangle's entries counted, by its coordinates' bits.
#[derive(Default)]
struct Counted {
    ordinary: usize,
    markers: usize,
}

impl RTree {
    /// Each invariant of the module's documentation found broken, as
    /// lines; none of a sound tree.
    ///
    /// # Errors
    ///
    /// Storage errors or malformed links.
    pub fn broken(&self) -> Result<Vec<String>> {
        let mut counted: BTreeMap<[u64; 4], Counted> = BTreeMap::new();
        let mut broken = Vec::new();
        let mut walk = Walk::new(self.clone(), None);
        while let Some((_, node)) = walk.leaf()? {
            for entry in &node.entries {
                let [lx, ly] = entry.bounds.lower().map(f64::to_bits);
                let [ux, uy] = entry.bounds.upper().map(f64::to_bits);
                let at = counted.entry([lx, ly, ux, uy]).or_default();
                if !entry.overflowed() {
                    at.ordinary = at.ordinary.saturating_add(1);
                    continue;
                }
                at.markers = at.markers.saturating_add(1);
                let held = u64::try_from(self.overflow_rows(entry)?.count()).unwrap_or(u64::MAX);
                if held != entry.rows() {
                    broken.push(format!("{:?} stands for {} rows, its generation holds {held}", entry.bounds, entry.rows()));
                }
            }
        }
        let threshold = self.overflow_threshold();
        for (bits, at) in counted {
            if at.markers > 1 || at.ordinary > threshold {
                broken.push(format!("{bits:x?} has {} entries for overflow rows and {} ordinary", at.markers, at.ordinary));
            }
        }
        Ok(broken)
    }
}
