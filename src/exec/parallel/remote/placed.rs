//! \[EXTENSION\] (RULES.md D1514) Where a spread part's morsels are
//! placed. They are dealt in turns of as many morsels as there are
//! threads here and on every member, each turn's first ones here, then
//! each member's in the order of their places, as many as it has threads.
//! So each node is given a share of the morsels its threads' share of all
//! the threads, spread along the part, and a morsel placed on a member
//! lies after those of its turn read here, which gives the member the time
//! it takes to begin before a thread here reaches it.

/// The place of each of `count` morsels, None for here, where `here`
/// threads read and each member has `each` of its place's threads.
pub(super) fn placed(count: usize, here: usize, each: &[usize]) -> Vec<Option<usize>> {
    let turn = each.iter().fold(here, |a, &w| a.saturating_add(w));
    if turn == 0 {
        return vec![None; count];
    }
    (0..count)
        .map(|n| {
            let mut at = n.checked_rem(turn).unwrap_or_default();
            if at < here {
                return None;
            }
            at = at.saturating_sub(here);
            for (i, &w) in each.iter().enumerate() {
                if at < w {
                    return Some(i);
                }
                at = at.saturating_sub(w);
            }
            None
        })
        .collect()
}

// Unit tests of where morsels are placed (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::placed;

    /// Verifies: [EXTENSION] RULES.md D1514. Morsels are dealt in turns,
    /// the threads here first, then each member's in order, each node a
    /// share of them its threads' share; a member of no threads is given
    /// none; and of no threads anywhere every morsel is read here.
    #[test]
    fn morsels_are_dealt_in_turns_by_threads() {
        assert_eq!(placed(7, 2, &[1, 2]), [None, None, Some(0), Some(1), Some(1), None, None]);
        assert_eq!(placed(4, 1, &[0, 1]), [None, Some(1), None, Some(1)]);
        assert_eq!(placed(3, 0, &[]), [None, None, None]);
        assert_eq!(placed(3, 0, &[1]), [Some(0), Some(0), Some(0)]);
    }
}
