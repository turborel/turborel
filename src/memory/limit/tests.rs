//! Unit tests of the memory limit read and what is sized of it (RULES.md
//! D2960, D2961, D3700, D3701, D3910, R-TEST-1). The system's files are given as text, so each
//! case is a system simulated.

use std::collections::HashMap;

use super::connections::copies_of;
use super::*;

/// What `files` holds at a path, as a system's file reads.
fn reader(files: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let files: HashMap<String, String> = files.iter().map(|(p, t)| ((*p).to_owned(), (*t).to_owned())).collect();
    move |path: &str| files.get(path).cloned()
}

/// Verifies: [DESIGN] RULES.md D2960, D3700. The limit is the least
/// `memory.max` of the process's group of version 2 and of each of its
/// parents, and `max` is none. A group whose files say no number has none.
/// A process whose groups name neither version 2's group nor version 1's
/// group of memory is refused (SQLCODE -900), as the limit cannot be read.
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
    let refused = limit_of("4:cpu,cpuacct:/d\n1:name=systemd:/d\n", &files).unwrap_err();
    assert_eq!(refused.code, Code::Unsupported);
    assert!(refused.msg.contains("no control group whose memory limit"), "{}", refused.msg);
    assert_eq!(bytes_of(" 4096 \n"), Some(4096));
}

/// Verifies: [DESIGN] RULES.md D3700. Version 1's limit is the least
/// `memory.limit_in_bytes` of the process's group of memory and of each of
/// its parents, under the hierarchy mounted for memory, and the page
/// counter's most it writes for none is none. On a system of both
/// versions the least of both stands.
#[test]
fn version_one_s_limit_is_read_too() {
    let files = reader(&[
        ("/sys/fs/cgroup/memory/docker/abc/memory.limit_in_bytes", "1073741824\n"),
        ("/sys/fs/cgroup/memory/docker/memory.limit_in_bytes", "9223372036854771712\n"),
        ("/sys/fs/cgroup/memory/memory.limit_in_bytes", "9223372036854771712\n"),
        ("/sys/fs/cgroup/memory/free/memory.limit_in_bytes", "9223372036854771712\n"),
        ("/sys/fs/cgroup/both/memory.max", "536870912\n"),
    ]);
    assert_eq!(limit_of("9:memory:/docker/abc\n", &files).unwrap(), Some(1 << 30_u32), "a container of version 1");
    assert_eq!(limit_of("4:memory,hugetlb:/docker/abc\n", &files).unwrap(), Some(1 << 30_u32), "controllers mounted together");
    assert_eq!(limit_of("9:memory:/free\n", &files).unwrap(), None, "version 1's none");
    assert_eq!(limit_of("9:memory:/docker/abc\n0::/both\n", &files).unwrap(), Some(512 << 20_u32), "the least of both");
    assert_eq!(bytes_of("4611686018427387904"), None, "from 2^62 on");
    assert_eq!(bytes_of("4611686018427387903"), Some(V1_NONE - 1));
}

/// Verifies: [DESIGN] RULES.md D2960. Off Linux the container's limit is
/// refused (SQLCODE -900), saying why and what to set instead. On Linux it
/// is read, a limit or none, or refused only where neither version of the
/// groups names one.
#[test]
fn the_container_limit_is_read_or_refused_clearly() {
    let read = contained();
    if cfg!(target_os = "linux") {
        assert!(read.as_ref().is_ok() || read.as_ref().is_err_and(|e| e.msg.contains("no control group")), "{read:?}");
    } else {
        let refused = read.unwrap_err();
        assert_eq!(refused.code, Code::Unsupported);
        assert!(refused.msg.contains("only Linux has") && refused.msg.contains("MEMORY.LIMIT_BYTES"), "{}", refused.msg);
    }
    assert_eq!(Contained.kind(), SOURCE_CONTAINER);
}

/// Verifies: [DESIGN] RULES.md D2961, D3701. Over a table of machines,
/// from a virtual machine of 512 MiB to a host of 128 GiB, the budget's
/// default is three quarters of the limit, the pool's a third of the
/// budget, a quarter of the limit, a store's cache's a sixth of the
/// budget, the work area's a sixteenth of it up to 256 MiB, and the
/// system's cache what the budget leaves of the limit. The budget is at
/// least its setting's least, and the work area then at its own least.
/// Under no limit each is its built-in default.
#[test]
fn what_follows_the_limit_is_sized_of_it() {
    const MIB: usize = 1 << 20;
    const GIB: usize = 1 << 30;
    let shapes = [
        (512 * MIB, Defaults { budget: 384 * MIB, pool: 128 * MIB, cache: 64 * MIB, work: 24 * MIB, system_cache: 128 * MIB }),
        (GIB, Defaults { budget: 768 * MIB, pool: 256 * MIB, cache: 128 * MIB, work: 48 * MIB, system_cache: 256 * MIB }),
        (2 * GIB, Defaults { budget: 1536 * MIB, pool: 512 * MIB, cache: 256 * MIB, work: 96 * MIB, system_cache: 512 * MIB }),
        (8 * GIB, Defaults { budget: 6 * GIB, pool: 2 * GIB, cache: GIB, work: 256 * MIB, system_cache: 2 * GIB }),
        (128 * GIB, Defaults { budget: 96 * GIB, pool: 32 * GIB, cache: 16 * GIB, work: 256 * MIB, system_cache: 32 * GIB }),
    ];
    for (limit, defaults) in shapes {
        assert_eq!(defaults_of(Some(limit)), defaults, "{limit}");
        assert!(defaults.pool <= applied(Some(limit), Sizes { budget: defaults.budget, pool: usize::MAX, cache: 0 }).pool, "{limit}");
    }
    let least = defaults_of(Some(1024));
    assert_eq!((least.budget, least.work, least.system_cache), (LEAST_BUDGET, 64 << 10_u32, 0), "the least budget");
    let built_in = Defaults {
        budget: crate::memory::DEFAULT_BUDGET,
        pool: crate::db::POOL_BYTES,
        cache: crate::db::POOL_BYTES,
        work: crate::spill::DEFAULT_WORK_MEMORY,
        system_cache: usize::try_from(crate::engine::rows::SYSTEM_CACHE_BYTES).unwrap(),
    };
    assert_eq!(defaults_of(None), built_in);
}

/// Verifies: [DESIGN] RULES.md D2961, D3701. A value set is held to three
/// quarters of the limit, and a pool or cache to half the budget held, so
/// a pool set for a larger machine, or a budget set below the pool's
/// default, never makes a pool the budget refuses (SQLCODE -918). Under no
/// limit each is as set.
#[test]
fn a_value_set_is_held_to_the_limit() {
    let least = applied(Some(1024), Sizes { budget: 1 << 30_u32, pool: 1 << 30_u32, cache: 1 << 16_u32 });
    assert_eq!(least, Sizes { budget: LEAST_BUDGET, pool: 512 << 10_u32, cache: 1 << 16_u32 }, "held to the least budget");
    let set = Sizes { budget: 1 << 30_u32, pool: 600 << 20_u32, cache: 1 << 20_u32 };
    assert_eq!(applied(Some(1 << 30_u32), set), Sizes { budget: 768 << 20_u32, pool: 384 << 20_u32, cache: 1 << 20_u32 });
    assert_eq!(applied(Some(1 << 40_u32), set), Sizes { budget: 1 << 30_u32, pool: 512 << 20_u32, cache: 1 << 20_u32 }, "the budget set");
    let sweep = Sizes { budget: 1 << 30_u32, pool: 32 << 30_u32, cache: 0 };
    assert_eq!(applied(Some(128 << 30_u32), sweep).pool, 512 << 20_u32, "a pool past the budget set");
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

/// Verifies: [DESIGN] RULES.md D3910, D3912. A connection's floor is 512
/// KiB and a copy is charged 8 KiB, 384 of them at most. The pool keeps
/// the share of itself the budget leaves once the most the connections
/// hold and what is yielded are taken off, to a work area's sixteenth at
/// least. Under no limit it is as given. Each connection may keep the copies that what
/// is free beside a room holds, at most 384.
#[test]
fn the_connections_the_memory_holds_are_sized_of_it() {
    const MIB: usize = 1 << 20;
    const KIB: usize = 1 << 10;
    let page = usize::try_from(crate::disk::pager::DEFAULT_PAGE_SIZE).unwrap();
    assert_eq!((FLOOR_BYTES, COPY_BYTES, page), (512 * KIB, 8 * KIB, 8 * KIB));
    assert_eq!(crate::engine::tree::leaves::MOST_COPIES, 384, "256 inner nodes and 128 leaves");
    assert_eq!(SESSION_BYTES, 512 * KIB + 384 * 8 * KIB, "a floor and the most copies");
    let defaults = defaults_of(Some(512 * MIB));
    let limit = Some(512 * MIB);
    assert_eq!(pool_beside(limit, defaults.budget, defaults.pool, (0, 0)), defaults.pool, "a third of the budget with none in");
    assert_eq!(pool_beside(limit, 384 * MIB, 96 * MIB, (16, 0)), 82 * MIB, "the share 16 sessions leave");
    assert_eq!(pool_beside(limit, 384 * MIB, 96 * MIB, (0, 96 * MIB)), 72 * MIB, "the share a yield leaves");
    assert_eq!(pool_beside(limit, 384 * MIB, 96 * MIB, (16, 96 * MIB)), 58 * MIB, "both");
    assert_eq!(pool_beside(limit, 384 * MIB, 128 * MIB, (400, 0)), 24 * MIB, "a work area's sixteenth at least");
    assert_eq!(pool_beside(None, 384 * MIB, 128 * MIB, (1000, 0)), 128 * MIB, "under no limit");
    assert_eq!(copies_of(64 * MIB, 0, 256), 32, "64 MiB among 256");
    assert_eq!(copies_of(80 * MIB, 16 * MIB, 256), 32, "beside the room");
    assert_eq!(copies_of(MIB, 16 * MIB, 4), 0, "none past the room");
    assert_eq!(copies_of(usize::MAX, 0, 1), 384, "at most 384");
    assert_eq!(copies_of(0, 0, 0), 384, "with no connection in");
}

/// Verifies: [DESIGN] RULES.md D3910. A login reserves its floor, which
/// stands, and the copies of the connections in take half of what the
/// standing reservations leave, the work grants' half kept free. A floor that does not fit, as work took that half, takes the
/// copies' room first. One that does not fit even then asks
/// the pool to give way, and is refused only if it still does not fit,
/// the copies sized again for those in. A connection leaving gives its
/// floor back and the copies grow again.
#[test]
fn logins_are_admitted_the_copies_giving_way_first() {
    const MIB: usize = 1 << 20;
    let budget = crate::memory::MemoryBudget::new(12 * MIB);
    let mut standing = budget.reserve(6 * MIB, "pool").unwrap();
    standing.stand();
    let pool = Mutex::new(Some(standing));
    let admission = Admission::default();
    let asked = AtomicUsize::new(0);
    let gives = || {
        asked.fetch_add(1, Ordering::Relaxed);
        if let Some(pool) = pool.lock().unwrap().as_mut() {
            pool.resize_anyway(4 * MIB);
        }
    };
    let (first, fell) = admission.admit(&budget, &gives).unwrap();
    assert_eq!((first.bytes(), budget.connections()), (FLOOR_BYTES, 1));
    // The pool and the floor stand, 6.5 MiB, and the grants share half of
    // the 5.5 left. The copies take the other half, 352 each.
    assert_eq!((budget.copies(), fell), (352, true));
    assert_eq!(budget.reserved_for(COPIES_CHARGE), 352 * COPY_BYTES);
    // Work takes the room, so the next floor fits only as the copies give
    // theirs back, the pool not asked.
    let work = budget.reserve(12 * MIB - budget.reserved(), "work").unwrap();
    let (second, _) = admission.admit(&budget, &gives).unwrap();
    // Nothing is free of the grants' half while the work holds it.
    let after = (budget.copies(), budget.reserved_for(COPIES_CHARGE), asked.load(Ordering::Relaxed));
    assert_eq!(after, (0, 0, 0), "the copies gave way");
    drop(work);
    let mut floors = vec![first, second];
    for _ in 0..4_u32 {
        floors.push(admission.admit(&budget, &gives).unwrap().0);
    }
    // Six floors stand beside the pool, 9 MiB, so the copies take half of
    // the 3 left, 32 each.
    assert_eq!((budget.copies(), asked.load(Ordering::Relaxed)), (32, 0));
    while let Ok((floor, _)) = admission.admit(&budget, &gives) {
        floors.push(floor);
    }
    assert!(asked.load(Ordering::Relaxed) > 0, "the pool was asked to give way");
    // With the pool at 4 MiB, 16 floors fill the 12 MiB, and none copies.
    assert_eq!((floors.len(), budget.connections(), budget.copies()), (16, 16, 0));
    assert_eq!(budget.reserved(), 12 * MIB);
    drop(floors.split_off(4));
    let grows = || {
        if let Some(pool) = pool.lock().unwrap().as_mut() {
            pool.resize_anyway(6 * MIB);
        }
    };
    for _ in 0..12_u32 {
        admission.leave(&budget, &grows);
    }
    assert_eq!(budget.connections(), 4);
    // The pool grew back to 6 MiB, which with 4 floors leaves 4 MiB, half
    // of it 64 copies each.
    assert_eq!(budget.copies(), 64);
}
