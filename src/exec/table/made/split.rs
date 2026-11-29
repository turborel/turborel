//! \[DESIGN\] (RULES.md D1326) A partition's groups merged a sub-part at
//! a time. A pair's first grouping is split among the partitions by the
//! second's columns alone (RULES.md D1113), so a value of those columns
//! that many groups share makes one partition hold them all. The groups
//! of such a partition are split again by bits of their whole key's hash
//! (`wide::sub_of`), which the partition was not found by, and each
//! sub-part is merged into a table of its own. A key's groups all fall in
//! one sub-part, so the sub-parts' tables hold the partition's groups,
//! each in one of them, as the partition's table would.

use super::wide::sub_of;
use super::{GroupTable, Made, narrow};
use crate::error::Result;
use crate::storage::mask::index;

impl Made {
    /// How many groups it holds.
    pub(in crate::exec) fn groups(&self) -> usize {
        self.hashes.len()
    }
}

impl GroupTable {
    /// Merges into its own the groups of `made` that sub-part `sub` of
    /// those `bits` bits name holds, of partition `part`, or of every
    /// group of `made` frozen whole if none, in their order, as `absorb`
    /// and `absorb_whole` merge them all.
    ///
    /// # Errors
    ///
    /// As `absorb`.
    pub(in crate::exec) fn absorb_sub(&mut self, made: &Made, part: Option<usize>, (sub, bits): (usize, u32)) -> Result<()> {
        let ours = |&place: &u32| made.hashes.get(index(place)).is_some_and(|&hash| sub_of(hash, bits) == sub);
        let places: Vec<u32> = match part {
            Some(part) => made.places_of(part).iter().copied().filter(ours).collect(),
            None => (0..made.hashes.len()).map(narrow).filter(ours).collect(),
        };
        self.absorb_places(made, &places)
    }
}

// Unit tests that the sub-parts' tables hold the partition's groups (RULES.md
// R-TEST-1).
#[cfg(test)]
mod tests;
