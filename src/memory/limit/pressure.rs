//! \[DESIGN\] The buffer pool yields to the system's cache as the process's
//! group stalls on memory (RULES.md D3912). Linux tells the time the tasks
//! of a control group waited on memory, reclaiming it or reading again
//! pages the system dropped, as pressure stall information, the total of
//! `some` in version 2's `memory.pressure` in microseconds. A process that
//! reads its files through the system's cache needs that cache to hold
//! what its pool misses. The budget leaves the system's cache a quarter of
//! the limit (D2961), which holds a working set past the pool on some
//! machines and not on others, so no share fixed in advance is right for
//! both. The stall is the measure of it.
//!
//! Each second the job that follows the limit reads the total again. Where
//! the group stalled more than `STALL_TARGET` of the second, the pool
//! yields an eighth of what it may still yield. Where it stalled less than
//! half of that, it takes back a sixty-fourth of the budget, so a yield
//! made under a burst is taken back within a minute of quiet. What is
//! yielded is held as a standing reservation of the budget,
//! `YIELD_CHARGE`, so the pool, the work grants and the connections'
//! copies all see the budget less it, and the memory is the system's.
//! This is the controller of Weiner et al., "TMO: Transparent Memory
//! Offloading in Datacenters", ASPLOS 2022, whose Senpai sizes a group's
//! memory by its pressure stall against a target, applied to the pool
//! within the budget in place of the group's limit.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::{CGROUP_ROOT, CGROUPS, V2_LINE};
use crate::memory::{MemoryBudget, Reservation};
use crate::sync::lock_builtin;

/// Version 2's pressure stall information of a group's memory.
const MEMORY_PRESSURE: &str = "memory.pressure";
/// The system's own, where the group's cannot be read.
const SYSTEM_PRESSURE: &str = "/proc/pressure/memory";
/// The line of a pressure file that counts the time some task stalled.
const SOME: &str = "some ";
/// The field of that line that gives the total, in microseconds.
const TOTAL: &str = "total=";
/// What the bytes the pool yields are listed as in the budget's
/// reservations.
pub const YIELD_CHARGE: &str = "the system's cache";
/// \[DESIGN\] The share of a second, in thousandths, past which the
/// group's stall on memory has the pool yield. A thousandth is a
/// millisecond in a second, the stall of a few reads again from a disk
/// that serves one in a tenth of a millisecond, below which the system's
/// cache holds what the pool misses (RULES.md D3912).
const STALL_TARGET: u64 = 1;
/// Thousandths, which `STALL_TARGET` counts in.
const PER_MILLE: u64 = 1000;
/// \[DESIGN\] A stall past the target yields this part of what may still
/// be yielded, so the pool halves in about five seconds of stall and
/// never overshoots a stall that one step ends.
const SHRINK_PART: usize = 8;
/// \[DESIGN\] A second of no stall takes back this part of the budget, so
/// the most yielded comes back within a minute.
const GROW_PART: usize = 64;
/// \[DESIGN\] The most the pool yields is this part of the budget, half,
/// so the pool at its least, the connections' floors and a work area
/// still fit beside it.
const MOST_PART: usize = 2;

/// \[DESIGN\] The microseconds the process's group, or else the system,
/// stalled on memory, read of version 2's pressure stall information on
/// Linux. None elsewhere, or where neither can be read.
pub(crate) fn stalled() -> Option<u64> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let read = |path: &str| std::fs::read_to_string(path).ok();
    stalled_of(read(CGROUPS).as_deref(), &read)
}

/// The total stall of the version 2 group `groups` names, read by `read`,
/// or else the system's.
fn stalled_of(groups: Option<&str>, read: &dyn Fn(&str) -> Option<String>) -> Option<u64> {
    let group = groups.and_then(|g| g.lines().find_map(|line| line.strip_prefix(V2_LINE)));
    let own = group.and_then(|path| read(&format!("{CGROUP_ROOT}{}/{MEMORY_PRESSURE}", path.trim().trim_end_matches('/'))));
    own.or_else(|| read(SYSTEM_PRESSURE)).as_deref().and_then(total_of)
}

/// The total of the `some` line of a pressure file.
fn total_of(text: &str) -> Option<u64> {
    let line = text.lines().find(|l| l.starts_with(SOME))?;
    line.split_whitespace().find_map(|field| field.strip_prefix(TOTAL))?.parse().ok()
}

/// \[DESIGN\] The bytes yielded after a step from `yielded`, when the
/// group stalled `stalled` microseconds of `elapsed` under a budget of
/// `budget` bytes, as the module says.
pub(crate) fn stepped(yielded: usize, (stalled, elapsed): (u64, u64), budget: usize) -> usize {
    let most = budget.checked_div(MOST_PART).unwrap_or(0);
    let stall = u128::from(stalled).saturating_mul(u128::from(PER_MILLE));
    let target = u128::from(elapsed).saturating_mul(u128::from(STALL_TARGET));
    if elapsed == 0 {
        yielded
    } else if stall > target {
        let left = most.saturating_sub(yielded);
        yielded.saturating_add(left.checked_div(SHRINK_PART).unwrap_or(0)).min(most)
    } else if stall.saturating_mul(2) < target {
        yielded.saturating_sub(budget.checked_div(GROW_PART).unwrap_or(0))
    } else {
        yielded.min(most)
    }
}

/// The stall last read, and when.
type Read = Option<(u64, Instant)>;

/// \[DESIGN\] What a database's pool yields to the system's cache now, as
/// the module says.
#[derive(Default)]
pub(crate) struct Yielding {
    /// The stall last read and when.
    last: Mutex<Read>,
    /// The reservation of what is yielded, once made.
    held: Mutex<Option<Reservation>>,
    /// The bytes yielded.
    bytes: AtomicUsize,
}

impl Yielding {
    /// The bytes yielded now.
    pub(crate) fn bytes(&self) -> usize {
        self.bytes.load(Ordering::Acquire)
    }

    /// \[DESIGN\] Steps on `stalled`, the total read at `now`, of
    /// `budget`, and holds what is yielded as a standing reservation of
    /// it. A read of none yields nothing. Gives whether the yield moved.
    pub(crate) fn step(&self, budget: &Arc<MemoryBudget>, stalled: Option<u64>, now: Instant) -> bool {
        let before = self.bytes();
        let after = match stalled {
            None => 0,
            Some(total) => {
                let mut last = lock_builtin(&self.last);
                let was = last.replace((total, now));
                was.map_or(before, |(then, at)| {
                    let elapsed = u64::try_from(now.saturating_duration_since(at).as_micros()).unwrap_or(u64::MAX);
                    stepped(before, (total.saturating_sub(then), elapsed), budget.limit())
                })
            }
        };
        if after == before {
            return false;
        }
        let mut held = lock_builtin(&self.held);
        if held.is_none() {
            let Ok(mut made) = budget.reserve(0, YIELD_CHARGE) else { return false };
            made.stand();
            *held = Some(made);
        }
        if let Some(reservation) = held.as_mut() {
            // Taken whatever the budget holds now, as the pool lets its
            // frames past its new bound go after.
            reservation.resize_anyway(after);
        }
        self.bytes.store(after, Ordering::Release);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D3912. The stall is the total of the
    /// group's `some` line, or the system's where the group's cannot be
    /// read, and none where neither is.
    #[test]
    fn the_stall_is_read_of_the_group_or_the_system() {
        let text = "some avg10=0.00 avg60=0.00 avg300=0.00 total=1234\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=99\n";
        let group = |path: &str| (path == "/sys/fs/cgroup/a/b/memory.pressure").then(|| text.to_owned());
        assert_eq!(stalled_of(Some("0::/a/b\n"), &group), Some(1234));
        let system = |path: &str| (path == SYSTEM_PRESSURE).then(|| text.replace("1234", "77"));
        assert_eq!(stalled_of(Some("0::/a/b\n"), &system), Some(77), "the system's");
        assert_eq!(stalled_of(None, &system), Some(77));
        assert_eq!(stalled_of(Some("0::/a/b\n"), &|_: &str| None::<String>), None);
        assert_eq!(total_of("some avg10=1.00 total=x\n"), None);
    }

    /// Verifies: [DESIGN] RULES.md D3912. A stall past a thousandth of the
    /// time yields an eighth of what is left to yield, up to half the
    /// budget; one below half the target takes back a sixty-fourth of the
    /// budget; one between holds.
    #[test]
    fn a_stall_yields_and_quiet_takes_back() {
        let budget = 1024_usize << 20_u32;
        let second = 1_000_000_u64;
        let mut yielded = 0;
        for _ in 0..64_u32 {
            yielded = stepped(yielded, (5_000, second), budget);
        }
        assert!(yielded <= budget >> 1_u32 && yielded > (budget >> 1_u32) - (budget >> 10_u32), "near half: {yielded}");
        assert_eq!(stepped(0, (5_000, second), budget), budget >> 4_u32, "an eighth of half");
        assert_eq!(stepped(yielded, (800, second), budget), yielded, "between holds");
        assert_eq!(stepped(yielded, (0, second), budget), yielded - (budget >> 6_u32));
        assert_eq!(stepped(budget >> 7_u32, (0, second), budget), 0);
        assert_eq!(stepped(yielded, (5_000, 0), budget), yielded, "no time elapsed");
    }

    /// Verifies: [DESIGN] RULES.md D3912. What is yielded is a standing
    /// reservation of the budget, made at the first stall, grown with it,
    /// and none where no stall can be read.
    #[test]
    fn the_yield_is_reserved_of_the_budget() {
        let budget = MemoryBudget::new(64 << 20_u32);
        let yielding = Yielding::default();
        let start = Instant::now();
        assert!(!yielding.step(&budget, Some(0), start), "the first read only notes the total");
        let later = start.checked_add(std::time::Duration::from_secs(1)).unwrap();
        assert!(yielding.step(&budget, Some(10_000), later));
        assert_eq!(yielding.bytes(), 4 << 20_u32);
        assert_eq!(budget.reserved_for(YIELD_CHARGE), 4 << 20_u32);
        assert_eq!(budget.standing(), 4 << 20_u32);
        assert!(yielding.step(&budget, None, later));
        assert_eq!(budget.reserved_for(YIELD_CHARGE), 0, "none read, none yielded");
    }
}
