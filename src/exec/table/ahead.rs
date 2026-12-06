//! \[DESIGN\] (RULES.md D3901) Asking for the lines a merge's probes
//! will read before they read them. A merge probes a table for each key in
//! turn, and of many groups each probe misses the cache twice, at its slot
//! and at the row of keys the slot names. Group prefetching (Chen,
//! Ailamaki, Gibbons and Mowry, "Improving Hash Join Performance through
//! Prefetching", ICDE 2004) takes the keys a group at a time and asks for
//! the lines of a stage of the whole group at once, here pipelined over the
//! groups. Before the keys of a group are probed, the slots of the group
//! two on are asked for, and the rows named by the slots of the next,
//! asked for a group before. Each stage is one call of the kernels
//! (`Kernels::prefetch`), so no key pays a call of its own.

/// \[DESIGN\] (RULES.md D3901) The keys of a group whose lines are asked
/// for at once.
pub(super) const GROUP: usize = 16;

/// The line `at` lies on, to ask for.
pub(super) fn line<T>(at: &T) -> *const u8 {
    std::ptr::from_ref(at).cast()
}

/// The keys of the group `k` groups on of the one at `n` of `all`.
pub(super) fn group_on<T>(all: &[T], n: usize, k: usize) -> &[T] {
    let from = n.saturating_add(GROUP.saturating_mul(k));
    all.get(from..from.saturating_add(GROUP).min(all.len())).unwrap_or_default()
}
