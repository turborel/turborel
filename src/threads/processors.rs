//! \[DESIGN\] The processors the process may run on, asked again while it
//! runs (RULES.md D2520). A server whose allowance of processors grows or
//! shrinks, as its container's quota or its affinity changes, uses what it
//! has without a restart. The count is asked again as any setting of the
//! database changes and as a program asks, as `turboreld` does on SIGHUP.
//! Asking reads a few of the system's files, so no statement asks.
//!
//! On Linux the count is that of the process, whatever thread asks. A
//! session's thread may be held to fewer processors than its process
//! (RULES.md D682), so the thread's own affinity, which the standard
//! library reads, would undercount, and so may the first thread's, as a
//! program or a tool spreading threads over processors may hold it to
//! one. The affinity is the processors its threads allowed more than one
//! may run on, or those it started on if every thread is held to one,
//! within its control group's cpuset (`allowed.rs`, RULES.md D3070). The quota is the least of the control
//! group's and each of its parents', ceilinged, of version 2 (`cpu.max`)
//! or 1 (`cpu.cfs_quota_us` over `cpu.cfs_period_us`), mounted where
//! systems mount them, `/sys/fs/cgroup`. Elsewhere, or if those files
//! cannot be read, it is the standard library's count of the asking
//! thread.
//!
//! What follows the count is kept with it. EXECUTOR.WORKERS of 0 reads it
//! as each statement is planned, and each setting a program names
//! (`Database::follow_processors`), as a server names SERVER.WORKERS, has a
//! default of its multiple of it, set again as it changes.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::sync::lock_builtin;

mod allowed;

/// \[DESIGN\] Where systems mount the control groups.
const CGROUP_ROOT: &str = "/sys/fs/cgroup";
/// The status of the process, of its first thread.
const STATUS: &str = "/proc/self/status";
/// The control groups of the process.
const CGROUPS: &str = "/proc/self/cgroup";
/// The processors of the machine online, whatever the process is allowed.
const ONLINE: &str = "/sys/devices/system/cpu/online";
/// The line of the status naming the processors allowed.
const ALLOWED: &str = "Cpus_allowed_list:";
/// Version 2's quota and period, or `max`.
const CPU_MAX: &str = "cpu.max";
/// Version 1's quota, `-1` for none.
const CFS_QUOTA: &str = "cpu.cfs_quota_us";
/// Version 1's period.
const CFS_PERIOD: &str = "cpu.cfs_period_us";
/// Version 1's controller of processor time, as a group's line names it.
const CPU_CONTROLLER: &str = "cpu";
/// Version 2's quota of none.
const NO_QUOTA: &str = "max";
/// \[DESIGN\] The most parents of a control group walked, past any
/// system's depth (R-CF-6).
const MOST_DEPTH: usize = 64;

/// A setting whose default follows the count.
#[derive(Debug, Clone)]
pub(crate) struct Follower {
    /// Its name.
    pub(crate) name: String,
    /// Its default for each processor.
    pub(crate) each: usize,
    /// Its most default.
    pub(crate) most: usize,
}

impl Follower {
    /// Its default of `processors`.
    pub(crate) fn of(&self, processors: usize) -> usize {
        processors.saturating_mul(self.each).min(self.most)
    }
}

/// The count, what follows it, and a count simulated for tests.
#[derive(Debug)]
pub(crate) struct Processors {
    count: AtomicUsize,
    /// A count given in place of the system's, 0 for none.
    simulated: AtomicUsize,
    followers: Mutex<Vec<Follower>>,
}

impl Default for Processors {
    fn default() -> Self {
        Processors { count: AtomicUsize::new(asked()), simulated: AtomicUsize::new(0), followers: Mutex::default() }
    }
}

impl Processors {
    /// The count as last asked.
    pub(crate) fn get(&self) -> usize {
        self.count.load(Ordering::Acquire)
    }

    /// Asks the count again, and gives it if it changed.
    pub(crate) fn ask(&self) -> Option<usize> {
        let now = match self.simulated.load(Ordering::Acquire) {
            0 => asked(),
            n => n,
        };
        (self.count.swap(now, Ordering::AcqRel) != now).then_some(now)
    }

    /// Gives `count` in place of the system's from the next asking on, or
    /// the system's again for none. Only tests and the test hooks ask it.
    #[cfg(any(test, feature = "test-hooks"))]
    pub(crate) fn simulate(&self, count: Option<usize>) {
        self.simulated.store(count.unwrap_or(0).max(usize::from(count.is_some())), Ordering::Release);
    }

    /// Keeps `follower` as following the count.
    pub(crate) fn follow(&self, follower: Follower) {
        let mut followers = lock_builtin(&self.followers);
        followers.retain(|f| f.name != follower.name);
        followers.push(follower);
    }

    /// What follows the count.
    pub(crate) fn followers(&self) -> Vec<Follower> {
        lock_builtin(&self.followers).clone()
    }
}

/// The count the system gives now, at least 1, as the module says.
pub(crate) fn asked() -> usize {
    let thread = || std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    if !cfg!(target_os = "linux") {
        return thread();
    }
    let read = |path: &str| std::fs::read_to_string(path).ok();
    let groups = read(CGROUPS);
    let Some(allowed) = allowed::allowed(&read, groups.as_deref()).map(|spans| allowed::count(&spans)) else { return thread() };
    let quota = groups.and_then(|g| quota_of(&g, &read));
    quota.map_or(allowed, |q| allowed.min(q)).max(1)
}

/// \[DESIGN\] The processors the process may run on now, its affinity
/// within its quota, as the module says, at least 1. What is made once as
/// the process starts and should not outrun its quota, as a server's I/O
/// threads, is made for these (RULES.md D3702).
pub fn allowed() -> usize {
    asked()
}

/// \[DESIGN\] The processors of the machine online, the most the process
/// could be allowed as its quota or affinity grows (RULES.md D2520). What
/// is sized once for the most the process might use, as the stripes of
/// the lock activity, is made for these; what should not outrun the
/// quota uses `allowed`. On Linux they are read of the system, elsewhere they are
/// the standard library's count, at least 1.
pub fn online() -> usize {
    let thread = || std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let read = || std::fs::read_to_string(ONLINE).ok().and_then(|list| listed(list.trim()));
    let found = if cfg!(target_os = "linux") { read() } else { None };
    found.unwrap_or_else(thread).max(1)
}

/// The processors a list of ranges and single ones, `0-3,6`, names.
fn listed(ranges: &str) -> Option<usize> {
    allowed::spans_of(ranges).map(|spans| allowed::count(&spans))
}

/// The least quota of the control groups `groups` names, and each of
/// their parents', in processors rounded up, read by `read`, if any.
fn quota_of(groups: &str, read: &dyn Fn(&str) -> Option<String>) -> Option<usize> {
    let mut least: Option<usize> = None;
    for line in groups.lines() {
        let mut parts = line.splitn(3, ':');
        let (Some(_), Some(controllers), Some(path)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let found = if controllers.is_empty() {
            walk(CGROUP_ROOT, path, &|dir| v2_quota(dir, read))
        } else if controllers.split(',').any(|c| c == CPU_CONTROLLER) {
            walk(&format!("{CGROUP_ROOT}/{controllers}"), path, &|dir| v1_quota(dir, read))
        } else {
            None
        };
        least = least.into_iter().chain(found).min();
    }
    least
}

/// The least quota `quota` reads of the group at `path` under `base` and
/// of each of its parents, if any.
fn walk(base: &str, path: &str, quota: &dyn Fn(&str) -> Option<usize>) -> Option<usize> {
    let mut least: Option<usize> = None;
    let mut at = path.trim_end_matches('/').to_owned();
    for _ in 0..MOST_DEPTH {
        least = least.into_iter().chain(quota(&format!("{base}{at}"))).min();
        let Some(cut) = at.rfind('/') else { break };
        at.truncate(cut);
    }
    least
}

/// Version 2's quota of the group at `dir`, if it has one.
fn v2_quota(dir: &str, read: &dyn Fn(&str) -> Option<String>) -> Option<usize> {
    let text = read(&format!("{dir}/{CPU_MAX}"))?;
    let mut parts = text.split_whitespace();
    let quota = parts.next().filter(|q| *q != NO_QUOTA)?.parse::<u64>().ok()?;
    ceiling(quota, parts.next()?.parse::<u64>().ok()?)
}

/// Version 1's quota of the group at `dir`, if it has one.
fn v1_quota(dir: &str, read: &dyn Fn(&str) -> Option<String>) -> Option<usize> {
    let quota = read(&format!("{dir}/{CFS_QUOTA}"))?.trim().parse::<i64>().ok()?;
    let period = read(&format!("{dir}/{CFS_PERIOD}"))?.trim().parse::<u64>().ok()?;
    ceiling(u64::try_from(quota).ok()?, period)
}

/// `quota` over `period`, rounded up, at least 1.
fn ceiling(quota: u64, period: u64) -> Option<usize> {
    usize::try_from(quota.checked_add(period.checked_sub(1)?)?.checked_div(period)?).ok().map(|n| n.max(1))
}

#[cfg(test)]
mod tests;
