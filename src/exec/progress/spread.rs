//! \[EXTENSION\] The rows the members of a replica group counted of a
//! statement's parts spread to them (RULES.md D2645). A member runs its part
//! of a spread pipeline as its own statement does, its scans counting as
//! any scan counts, and tells the rows each node of the part read with each
//! answer it gives. The primary keeps the latest each member told of each
//! node, beside the node's own count, so a reader sees how far each member
//! has gone. A member tells counts that only grow, so the latest is the
//! most.

/// \[EXTENSION\] The rows one member counted of one node so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberRows {
    /// The member, by its number in the replica group.
    pub member: u64,
    /// The node, by its number in the statement's plan.
    pub node: u32,
    /// The rows it counted.
    pub rows: u64,
}

/// `told` noted in `kept`, the latest of its member and node, kept in the
/// order members were first told of.
pub(super) fn noted(kept: &mut Vec<MemberRows>, told: MemberRows) {
    match kept.iter_mut().find(|k| k.member == told.member && k.node == told.node) {
        Some(had) => had.rows = had.rows.max(told.rows),
        None => kept.push(told),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D2645. A member's count of a node is
    /// kept as the most it told, a later and smaller one changing nothing,
    /// and each member and node apart.
    #[test]
    fn a_member_count_keeps_the_most_told() {
        let mut kept = Vec::new();
        let told = |member, node, rows| MemberRows { member, node, rows };
        noted(&mut kept, told(1, 0, 10));
        noted(&mut kept, told(2, 0, 5));
        noted(&mut kept, told(1, 0, 30));
        noted(&mut kept, told(1, 0, 20));
        noted(&mut kept, told(1, 2, 4));
        assert_eq!(kept, [told(1, 0, 30), told(2, 0, 5), told(1, 2, 4)]);
    }
}
