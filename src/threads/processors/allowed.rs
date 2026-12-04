//! \[DESIGN\] The processors the process may run on, as a set (RULES.md
//! D3070). Linux keeps an affinity for each thread, not for the process.
//! A thread held to one processor is placed there, as a program that
//! embeds the database may place its first thread, or a tool that spreads
//! a process's threads over processors places each, and says nothing of
//! what the process may use. So the set is every processor any thread
//! allowed more than one may run on. If every thread is held to one, it is
//! the processors the process started on, as its first thread's affinity
//! was first read, and if that read found none, those its threads hold.
//! It is within the processors its control group's cpuset gives. A cpuset
//! narrowed or widened, as a container's is, moves it at once, and so does
//! an affinity given every thread, as `taskset -a -p` gives it, of more
//! than one processor. A thread held to fewer, the first or a session's
//! (RULES.md D682), leaves it.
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

/// The affinities of the process's threads, joined.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Held {
    /// Those of the threads allowed more than one processor.
    pub(super) wide: Spans,
    /// Those of every thread.
    pub(super) all: Spans,
}

impl Held {
    /// What a thread of the affinity `spans` adds.
    fn add(&mut self, spans: &[Span]) {
        if count(spans) > 1 {
            self.wide = joined(self.wide.iter().chain(spans).copied().collect());
        }
        self.all = joined(self.all.iter().chain(spans).copied().collect());
    }
}

/// The processors the process may run on now, read by `read`, as the
/// module says, or `None` if no affinity can be read.
pub(super) fn allowed(read: &dyn Fn(&str) -> Option<String>, groups: Option<&str>) -> Option<Spans> {
    let first = read(STATUS).as_deref().and_then(list_of).and_then(spans_of);
    let started = STARTED.get_or_init(|| first.clone().unwrap_or_default());
    let threads: Option<Vec<String>> =
        std::fs::read_dir(TASKS).ok().map(|dir| dir.filter_map(|e| e.ok()?.file_name().into_string().ok()).collect());
    let held = threads.and_then(|ids| of_threads(&ids, read)).or_else(|| {
        let mut alone = Held::default();
        alone.add(&first?);
        Some(alone)
    })?;
    let cpuset = groups.and_then(|g| cpuset_of(g, read));
    Some(chosen(started, &held, cpuset.as_deref()))
}

/// The set of a process that started on `started` and whose threads hold
/// `held`, within `cpuset` if there is one, as the module says.
pub(super) fn chosen(started: &[Span], held: &Held, cpuset: Option<&[Span]>) -> Spans {
    let set = match (held.wide.is_empty(), started.is_empty()) {
        (false, _) => &held.wide[..],
        (true, false) => started,
        (true, true) => &held.all[..],
    };
    match cpuset {
        Some(given) => common(set, given),
        None => set.to_vec(),
    }
}

/// The list of processors a status names, as `0-3,6`.
pub(super) fn list_of(status: &str) -> Option<&str> {
    status.lines().find_map(|l| l.strip_prefix(ALLOWED)).map(str::trim)
}

/// The affinities of the threads `ids`, their statuses read by `read`. A
/// thread that ended as they were listed has no status and is passed over,
/// and one whose list is not of numbers adds none. `None` if no status
/// names its list.
pub(super) fn of_threads(ids: &[String], read: &dyn Fn(&str) -> Option<String>) -> Option<Held> {
    let mut held = Held::default();
    let mut named = false;
    for id in ids {
        let Some(status) = read(&format!("{TASKS}/{id}/status")) else { continue };
        if let Some(list) = list_of(&status) {
            held.add(&spans_of(list).unwrap_or_default());
            named = true;
        }
    }
    named.then_some(held)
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
