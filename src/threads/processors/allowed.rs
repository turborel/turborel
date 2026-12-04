//! \[DESIGN\] The processors the process may run on, as a set (RULES.md
//! D3070). Linux keeps an affinity for each thread, not for the process,
//! and a program or a tool that spreads threads over processors may hold
//! each thread to one of them, the first among them, while the process may
//! run on many. What any thread may run on now, joined, sees no more than
//! the processors its threads hold. So the set is the processors the
//! process started on, as its first thread's affinity was first read,
//! with every processor any of its threads may run on now, within the
//! processors its control group's cpuset gives now. A cpuset narrowed, as
//! a container's is, narrows it at once. An affinity widened for every
//! thread, as `taskset -a -p` widens it, widens it. A thread held to fewer
//! processors, the first or a session's (RULES.md D682), leaves it.
//!
//! A set is kept as the ranges of processors it holds, sorted and joined,
//! so a list of `0-3,6` is two ranges and no processor is counted twice.

use std::sync::OnceLock;

use super::{ALLOWED, CGROUP_ROOT, MOST_DEPTH, STATUS};

/// The threads of the process, a directory each, holding its status.
const TASKS: &str = "/proc/self/task";
/// Version 2's processors a group's tasks may run on now.
const CPUS_EFFECTIVE: &str = "cpuset.cpus.effective";
/// Version 1's processors a group's tasks may run on now.
const EFFECTIVE_CPUS: &str = "cpuset.effective_cpus";
/// Version 1's controller of processors, as a group's line names it.
const CPUSET_CONTROLLER: &str = "cpuset";

/// A range of processors, its first and last.
pub(super) type Span = (usize, usize);
/// A set of processors, its ranges sorted and joined.
pub(super) type Spans = Vec<Span>;

/// \[DESIGN\] The processors the process started on, as its first thread's
/// affinity was first read, kept for the life of the process (RULES.md
/// D3070). It is written once, as `OnceLock` allows.
static STARTED: OnceLock<Spans> = OnceLock::new();

/// The processors the process may run on now, read by `read`, as the
/// module says, or `None` if no affinity can be read.
pub(super) fn allowed(read: &dyn Fn(&str) -> Option<String>, groups: Option<&str>) -> Option<Spans> {
    let first = read(STATUS).as_deref().and_then(list_of).and_then(spans_of);
    let started = STARTED.get_or_init(|| first.clone().unwrap_or_default());
    let threads: Option<Vec<String>> =
        std::fs::read_dir(TASKS).ok().map(|dir| dir.filter_map(|e| e.ok()?.file_name().into_string().ok()).collect());
    let now = threads.and_then(|ids| of_threads(&ids, read)).or(first)?;
    let cpuset = groups.and_then(|g| cpuset_of(g, read));
    Some(within(started, &now, cpuset.as_deref()))
}

/// The processors `started` and `now` hold together, within `cpuset` if
/// there is one.
pub(super) fn within(started: &[Span], now: &[Span], cpuset: Option<&[Span]>) -> Spans {
    let both = joined(started.iter().chain(now).copied().collect());
    match cpuset {
        Some(given) => common(&both, given),
        None => both,
    }
}

/// The list of processors a status names, as `0-3,6`.
pub(super) fn list_of(status: &str) -> Option<&str> {
    status.lines().find_map(|l| l.strip_prefix(ALLOWED)).map(str::trim)
}

/// The processors any of the threads `ids` may run on, their statuses
/// read by `read`. A thread that ended as they were listed has no status
/// and is passed over, and one whose list is not of numbers adds none.
/// `None` if no status names its list.
pub(super) fn of_threads(ids: &[String], read: &dyn Fn(&str) -> Option<String>) -> Option<Spans> {
    let mut spans = Vec::new();
    let mut named = false;
    for id in ids {
        let Some(status) = read(&format!("{TASKS}/{id}/status")) else { continue };
        if let Some(list) = list_of(&status) {
            spans.extend(spans_of(list).unwrap_or_default());
            named = true;
        }
    }
    named.then(|| joined(spans))
}

/// The processors the cpuset of the control groups `groups` names gives,
/// of the nearest group, the process's own or a parent, that says, read
/// by `read`, of version 2 or of version 1's cpuset hierarchy, if any.
pub(super) fn cpuset_of(groups: &str, read: &dyn Fn(&str) -> Option<String>) -> Option<Spans> {
    groups.lines().find_map(|line| {
        let mut parts = line.splitn(3, ':');
        let (Some(_), Some(controllers), Some(path)) = (parts.next(), parts.next(), parts.next()) else { return None };
        if controllers.is_empty() {
            nearest(CGROUP_ROOT, path, &|dir| read(&format!("{dir}/{CPUS_EFFECTIVE}")))
        } else if controllers.split(',').any(|c| c == CPUSET_CONTROLLER) {
            nearest(&format!("{CGROUP_ROOT}/{controllers}"), path, &|dir| read(&format!("{dir}/{EFFECTIVE_CPUS}")))
        } else {
            None
        }
    })
}

/// The set the group at `path` under `base`, or its nearest parent that
/// has one, gives by `list`.
fn nearest(base: &str, path: &str, list: &dyn Fn(&str) -> Option<String>) -> Option<Spans> {
    let mut at = path.trim_end_matches('/').to_owned();
    for _ in 0..MOST_DEPTH {
        if let Some(found) = list(&format!("{base}{at}")).as_deref().map(str::trim).and_then(spans_of) {
            return Some(found);
        }
        let cut = at.rfind('/')?;
        at.truncate(cut);
    }
    None
}

/// The set a list of ranges and single processors, `0-3,6`, names, or
/// `None` if a part is not one number or two in order.
pub(super) fn spans_of(ranges: &str) -> Option<Spans> {
    let spans: Option<Spans> = ranges
        .split(',')
        .map(|part| {
            let (first, last) = part.split_once('-').unwrap_or((part, part));
            let span = (first.trim().parse::<usize>().ok()?, last.trim().parse::<usize>().ok()?);
            (span.0 <= span.1).then_some(span)
        })
        .collect();
    spans.map(joined)
}

/// `spans` sorted, those that touch or overlap made one.
fn joined(mut spans: Spans) -> Spans {
    spans.sort_unstable();
    let mut out: Spans = Vec::with_capacity(spans.len());
    for (first, last) in spans {
        if let Some(end) = out.last_mut().filter(|end| first <= end.1.saturating_add(1)) {
            end.1 = end.1.max(last);
        } else {
            out.push((first, last));
        }
    }
    out
}

/// The processors both `a` and `b` hold.
fn common(a: &[Span], b: &[Span]) -> Spans {
    let mut out = Vec::new();
    for &(a0, a1) in a {
        for &(b0, b1) in b {
            let (first, last) = (a0.max(b0), a1.min(b1));
            if first <= last {
                out.push((first, last));
            }
        }
    }
    joined(out)
}

/// The processors `spans` holds.
pub(super) fn count(spans: &[Span]) -> usize {
    spans.iter().fold(0_usize, |sum, &(first, last)| sum.saturating_add(last.saturating_sub(first).saturating_add(1)))
}

#[cfg(test)]
mod tests;
