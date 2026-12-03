//! \[DESIGN\] (RULES.md D2750) The index entries a look up compares, counted
//! on its thread for the tests of what recovery's mending reads
//! (`db/recovery/tests.rs`). A method counts each entry its `holds` or
//! `rows` compares with the one asked of, so a test holds that the count
//! does not grow with the entries an index holds or with the rows that
//! share a key. Outside tests the count is not kept.

#[cfg(test)]
thread_local! {
    /// The entries compared on this thread since the test set it.
    pub(crate) static VISITED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Counts `entries` more compared on this thread.
#[inline]
pub(crate) fn visited(entries: usize) {
    #[cfg(test)]
    VISITED.with(|v| v.set(v.get().saturating_add(u64::try_from(entries).unwrap_or(u64::MAX))));
    #[cfg(not(test))]
    let _ = entries;
}
