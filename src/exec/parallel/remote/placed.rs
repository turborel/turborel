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
    (0..count).map(|n| place_of(n, here, each)).collect()
}

/// The place of morsel `n`, as `placed` deals them. A morsel past what the
/// parts' messages number, a u32, is read here, as no member could be
/// asked for it (RULES.md D1632).
fn place_of(n: usize, here: usize, each: &[usize]) -> Option<usize> {
    let turn = each.iter().fold(here, |a, &w| a.saturating_add(w));
    if turn == 0 || u32::try_from(n).is_err() {
        return None;
    }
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
}

// Unit tests of where morsels are placed (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::{place_of, placed};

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

    /// Verifies: [EXTENSION] RULES.md D1514, D1632. A morsel numbered past
    /// what a u32 holds is read here, never placed on a member, as the
    /// message asking a member for it could not number it, while the last
    /// a u32 holds is still placed.
    #[test]
    fn a_morsel_past_a_u32_is_read_here() {
        let last = usize::try_from(u32::MAX).unwrap();
        assert_eq!(place_of(last, 0, &[1]), Some(0));
        assert_eq!(place_of(last + 1, 0, &[1]), None);
    }
}
