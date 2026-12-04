//! Unit tests of the memory limit read and what is sized of it (RULES.md
//! D2960, D2961, R-TEST-1). The system's files are given as text, so each
//! case is a system simulated.

use std::collections::HashMap;

use super::*;

/// What `files` holds at a path, as a system's file reads.
fn reader(files: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let files: HashMap<String, String> = files.iter().map(|(p, t)| ((*p).to_owned(), (*t).to_owned())).collect();
    move |path: &str| files.get(path).cloned()
}

/// Verifies: [DESIGN] RULES.md D2960. The limit is the least `memory.max`
/// of the process's group of version 2 and of each of its parents, and
/// `max` is none. A group whose files say no number has none. A process
/// whose groups name none of version 2 is refused (SQLCODE -900), as the
/// limit cannot be read.
#[test]
fn the_limit_is_the_least_of_a_group_and_its_parents() {
    let files = reader(&[
        ("/sys/fs/cgroup/a/b/memory.max", "max\n"),
        ("/sys/fs/cgroup/a/memory.max", "536870912\n"),
        ("/sys/fs/cgroup/memory.max", "1073741824\n"),
        ("/sys/fs/cgroup/c/memory.max", "z\n"),
    ]);
    assert_eq!(limit_of("0::/a/b\n", &files).unwrap(), Some(512 << 20_u32), "the parent's");
    assert_eq!(limit_of("0::/\n", &files).unwrap(), Some(1 << 30_u32), "a container's own group");
    assert_eq!(limit_of("12:memory:/x\n0::/c\n", &reader(&[])).unwrap(), None, "no limit anywhere");
    assert_eq!(limit_of("0::/c\n", &reader(&[("/sys/fs/cgroup/c/memory.max", "z\n")])).unwrap(), None, "no number");
    let refused = limit_of("4:memory:/d\n", &files).unwrap_err();
    assert_eq!(refused.code, Code::Unsupported);
    assert!(refused.msg.contains("no control group of version 2"), "{}", refused.msg);
    assert_eq!(bytes_of(" 4096 \n"), Some(4096));
}

/// Verifies: [DESIGN] RULES.md D2960. Off Linux the container's limit is
/// refused (SQLCODE -900), saying why and what to set instead. On Linux it
/// is read, a limit or none, or refused only where the groups name none of
/// version 2.
#[test]
fn the_container_limit_is_read_or_refused_clearly() {
    let read = contained();
    if cfg!(target_os = "linux") {
        assert!(read.as_ref().is_ok() || read.as_ref().is_err_and(|e| e.msg.contains("version 2")), "{read:?}");
    } else {
        let refused = read.unwrap_err();
        assert_eq!(refused.code, Code::Unsupported);
        assert!(refused.msg.contains("only Linux has") && refused.msg.contains("MEMORY.LIMIT_BYTES"), "{}", refused.msg);
    }
    assert_eq!(Contained.kind(), SOURCE_CONTAINER);
}

/// Verifies: [DESIGN] RULES.md D2961. Under a limit the budget's default
/// is three quarters of it and the pool's an eighth of that, the budget
/// at least its setting's least; under none they are the built-in ones. A
/// value set is held to three quarters of the limit, and a pool or cache
/// to half the budget held; under no limit each is as set.
#[test]
fn what_follows_the_limit_is_sized_of_it() {
    assert_eq!(defaults_of(Some(256 << 20_u32)), (192 << 20_u32, 24 << 20_u32));
    assert_eq!(defaults_of(Some(1024)), (LEAST_BUDGET, 128 << 10_u32), "the budget at least its setting's least");
    let least = applied(Some(1024), Sizes { budget: 1 << 30_u32, pool: 1 << 30_u32, cache: 1 << 16_u32 });
    assert_eq!(least, Sizes { budget: LEAST_BUDGET, pool: 512 << 10_u32, cache: 1 << 16_u32 }, "held to the least budget");
    assert_eq!(defaults_of(None), (crate::memory::DEFAULT_BUDGET, crate::db::POOL_BYTES));
    let set = Sizes { budget: 1 << 30_u32, pool: 600 << 20_u32, cache: 1 << 20_u32 };
    assert_eq!(applied(Some(1 << 30_u32), set), Sizes { budget: 768 << 20_u32, pool: 384 << 20_u32, cache: 1 << 20_u32 });
    assert_eq!(applied(Some(1 << 40_u32), set), Sizes { budget: 1 << 30_u32, pool: 512 << 20_u32, cache: 1 << 20_u32 }, "the budget set");
    assert_eq!(applied(None, set), set);
}

/// Verifies: [DESIGN] RULES.md D2962. A limit falls when it is below the
/// one before, or is the first under none; one risen or gone does not. A
/// given limit is read as set, 0 as one byte, and counts its give backs.
#[test]
fn a_limit_falls_below_the_one_before() {
    let of = |limit: Option<usize>| Followed { limit, ..Followed::default() };
    assert!(of(Some(1)).fell_from(&of(Some(2))));
    assert!(of(Some(1)).fell_from(&of(None)), "a first limit");
    assert!(!of(Some(2)).fell_from(&of(Some(2))) && !of(Some(3)).fell_from(&of(Some(2))));
    assert!(!of(None).fell_from(&of(Some(2))) && !of(None).fell_from(&of(None)));
    let given = GivenLimit::new(Some(0));
    assert_eq!((given.limit().unwrap(), given.kind()), (Some(1), SOURCE_PROGRAM));
    given.set(None);
    given.give_back();
    assert_eq!((given.limit().unwrap(), given.given_back()), (None, 1));
}
