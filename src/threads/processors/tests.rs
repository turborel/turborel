//! Unit tests of the processors counted (RULES.md D2520, R-TEST-1). The
//! system's files are given as text, so each case is a system simulated.

use std::collections::HashMap;

use super::*;

/// What `files` holds at a path, as a system's file reads.
fn reader(files: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let files: HashMap<String, String> = files.iter().map(|(p, t)| ((*p).to_owned(), (*t).to_owned())).collect();
    move |path: &str| files.get(path).cloned()
}

/// The processors the status `status` allows, by its list.
fn allowed_of(status: &str) -> Option<usize> {
    allowed::list_of(status).and_then(listed)
}

/// Verifies: [DESIGN] RULES.md D2520. The processors allowed are counted
/// from the status's list of ranges and single processors, and a status
/// with no list, or a list not of numbers, counts none.
#[test]
fn the_affinity_is_counted_from_the_status() {
    assert_eq!(allowed_of("Name:\tx\nCpus_allowed_list:\t0-3,6,8-9\n"), Some(7));
    assert_eq!(allowed_of("Cpus_allowed_list:\t2\n"), Some(1));
    assert_eq!(allowed_of("Name:\tx\n"), None);
    assert_eq!(allowed_of("Cpus_allowed_list:\tz\n"), None);
    assert_eq!(allowed_of("Cpus_allowed_list:\t3-1\n"), None, "a range backwards");
    assert_eq!(listed("0-63"), Some(64), "as the machine's online list reads");
    assert_eq!(listed("0-3,2-5,5"), Some(6), "a processor named twice counts once");
    assert!(online() >= 1);
}

/// Verifies: [DESIGN] RULES.md D2520. A version 2 group's quota is its
/// own or a parent's, the least, rounded up, and `max` is none. A version
/// 1 group's is read of its controller's hierarchy, `-1` none. A process
/// in no group with a quota has none.
#[test]
fn the_quota_is_the_least_of_a_group_and_its_parents() {
    let v2 = reader(&[
        ("/sys/fs/cgroup/a/b/cpu.max", "max 100000\n"),
        ("/sys/fs/cgroup/a/cpu.max", "250000 100000\n"),
        ("/sys/fs/cgroup/cpu.max", "800000 100000\n"),
    ]);
    assert_eq!(quota_of("0::/a/b\n", &v2), Some(3), "the parent's 2.5, rounded up");
    assert_eq!(quota_of("0::/\n", &v2), Some(8));
    assert_eq!(quota_of("0::/c\n", &reader(&[])), None);
    let v1 = reader(&[
        ("/sys/fs/cgroup/cpu,cpuacct/d/cpu.cfs_quota_us", "50000\n"),
        ("/sys/fs/cgroup/cpu,cpuacct/d/cpu.cfs_period_us", "100000\n"),
        ("/sys/fs/cgroup/cpu,cpuacct/cpu.cfs_quota_us", "-1\n"),
        ("/sys/fs/cgroup/cpu,cpuacct/cpu.cfs_period_us", "100000\n"),
    ]);
    assert_eq!(quota_of("4:memory:/d\n3:cpu,cpuacct:/d\n", &v1), Some(1), "half a processor is one");
    assert_eq!(quota_of("3:cpu,cpuacct:/\n", &v1), None);
    assert_eq!(ceiling(1, 0), None, "no period");
}

/// Verifies: [DESIGN] RULES.md D2520. A count simulated is given as asked,
/// a change of it once, and the system's again once the simulation ends.
/// A follower's default is its multiple of the count, at most its most,
/// and a second of one name takes the first's place.
#[test]
fn a_simulated_count_is_asked_and_followed() {
    let processors = Processors::default();
    processors.simulate(Some(3));
    let first = processors.ask();
    assert_eq!(processors.get(), 3);
    assert_eq!(processors.ask(), None, "unchanged");
    assert!(first.is_none() || first == Some(3));
    processors.simulate(Some(0));
    assert_eq!(processors.ask(), Some(1), "at least one");
    processors.simulate(None);
    processors.ask();
    assert_eq!(processors.get(), asked());
    processors.follow(Follower { name: "W".into(), each: 4, most: 10 });
    processors.follow(Follower { name: "W".into(), each: 2, most: 10 });
    let followers = processors.followers();
    assert_eq!(followers.len(), 1);
    assert_eq!(followers.first().map(|f| (f.of(3), f.of(9))), Some((6, 10)));
}
