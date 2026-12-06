//! \[DESIGN\] (RULES.md D3901) Asking for the lines a probe will read
//! before it reads them. A merge probes a table for each key in turn, and
//! of many groups each probe misses the cache twice, at its slot and at the
//! row of keys the slot names. Software pipelined prefetching (Chen,
//! Ailamaki, Gibbons and Mowry, "Improving Hash Join Performance through
//! Prefetching", ICDE 2004) asks for the slot of the key `2 * AHEAD` on,
//! and for the row named by the slot of the key `AHEAD` on, whose slot was
//! asked for `AHEAD` keys before. No load waits on a line asked for, so
//! the misses of keys to come overlap the work of the probes between.

/// \[DESIGN\] (RULES.md D3901) The keys between a stage of a probe asked
/// for and the next. The lines asked for must come before their probe
/// and stay till it, so a stage must last a miss, about 80 ns of memory,
/// while a probe of a group found in cache runs about 10 ns. Eight probes
/// cover the miss, and two stages of eight keep at most 16 lines in flight
/// of the 16 a core's line fill buffers hold.
pub(super) const AHEAD: usize = 8;

/// Asks for the cache line `at` lies on, if any, as a hint that changes
/// nothing but when the line comes.
pub(super) fn fetch<T>(at: Option<&T>) {
    #[cfg(target_arch = "x86_64")]
    if let Some(at) = at {
        std::arch::x86_64::_mm_prefetch::<{ std::arch::x86_64::_MM_HINT_T0 }>(std::ptr::from_ref(at).cast());
    }
    #[cfg(not(target_arch = "x86_64"))]
    let _ = at;
}
