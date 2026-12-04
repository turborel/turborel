//! Unit tests of the set of processors the process may run on (RULES.md
//! D3070, R-TEST-1). The system's files are given as text, so each case
//! is a system simulated.

use std::collections::HashMap;

use super::*;

/// What `files` holds at a path, as a system's file reads.
fn reader(files: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let files: HashMap<String, String> = files.iter().map(|(p, t)| ((*p).to_owned(), (*t).to_owned())).collect();
    move |path: &str| files.get(path).cloned()
}

/// The set a list names, which each case's list does.
fn set(list: &str) -> Spans {
    spans_of(list).unwrap()
}

/// Verifies: [DESIGN] RULES.md D3070. A process started on eight
/// processors whose threads a tool spreading them holds each to one, the
/// first among them, may still run on the eight. Counting what its threads
/// hold now, or its first thread alone, gave fewer, and its statements
/// were planned for them; this failed before the fix (R-TEST-7). An
/// affinity widened for every thread widens the set, a cpuset narrows it,
/// and a process whose start was not read has what its threads hold.
#[test]
fn the_set_is_the_start_with_the_threads_now_within_the_cpuset() {
    let started = set("0,2,4,6,8,10,12,14");
    assert_eq!(count(&within(&started, &set("2,6"), None)), 8, "threads each held to one");
    assert_eq!(count(&within(&set("0-3"), &set("0-7"), None)), 8, "every thread widened");
    assert_eq!(within(&started, &set("2"), Some(set("0-3").as_slice())), set("0,2"), "a cpuset narrowed");
    assert_eq!(count(&within(&Vec::new(), &set("1-2"), None)), 2, "no start read");
}

/// Verifies: [DESIGN] RULES.md D3070. The threads' affinities are joined,
/// each processor counted once. A thread that ended as they were listed is
/// passed over, one whose list is not of numbers adds none, and threads
/// none of whose statuses names its list give none.
#[test]
fn the_threads_affinities_are_joined() {
    let system = reader(&[
        ("/proc/self/task/10/status", "Name:\tx\nCpus_allowed_list:\t2\n"),
        ("/proc/self/task/11/status", "Cpus_allowed_list:\t0-7\n"),
        ("/proc/self/task/12/status", "Cpus_allowed_list:\t6-9,12\n"),
        ("/proc/self/task/13/status", "Name:\ty\n"),
        ("/proc/self/task/15/status", "Cpus_allowed_list:\tz\n"),
    ]);
    let ids = |list: &[&str]| list.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
    assert_eq!(of_threads(&ids(&["10", "11", "12", "13", "14", "15"]), &system), Some(set("0-9,12")));
    assert_eq!(of_threads(&ids(&["10"]), &system), Some(set("2")), "the first alone");
    assert_eq!(of_threads(&ids(&["13", "14"]), &system), None, "no list");
    assert_eq!(of_threads(&ids(&["15"]), &system), Some(Vec::new()), "a list not of numbers");
}

/// Verifies: [DESIGN] RULES.md D3070. A version 2 group's cpuset is its
/// own or, if it has none, its nearest parent's. A version 1 group's is
/// read of the cpuset hierarchy. A process in no group with a cpuset has
/// none. Ranges that touch or overlap are one, and a list backwards is
/// none.
#[test]
fn the_cpuset_is_the_nearest_groups() {
    let v2 = reader(&[("/sys/fs/cgroup/a/cpuset.cpus.effective", "0-1,3\n"), ("/sys/fs/cgroup/cpuset.cpus.effective", "0-15\n")]);
    assert_eq!(cpuset_of("0::/a/b\n", &v2), Some(set("0-1,3")), "the parent's");
    assert_eq!(cpuset_of("0::/c\n", &v2), Some(set("0-15")), "the root's");
    assert_eq!(cpuset_of("0::/c\n", &reader(&[])), None);
    let v1 = reader(&[("/sys/fs/cgroup/cpuset/d/cpuset.effective_cpus", "4-5\n")]);
    assert_eq!(cpuset_of("4:memory:/d\n2:cpuset:/d\n", &v1), Some(set("4-5")));
    assert_eq!(cpuset_of("4:memory:/d\n", &v1), None);
    assert_eq!(spans_of("3,0-1,2,7-8"), Some(vec![(0, 3), (7, 8)]));
    assert_eq!(spans_of("3-1"), None);
}
