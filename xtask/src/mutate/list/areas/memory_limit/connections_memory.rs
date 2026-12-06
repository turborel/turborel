//! The mutations of the memory a server's connections are charged
//! (R-TEST-9, RULES.md D3910) and of a shadowed file's commit past
//! FILES.MAX_OPEN (D3911). Of the connections, a login's floor left
//! uncharged, the copies sized as if the budget were empty, a floor that
//! does not fit taking nothing from the copies, the pool never asked to
//! give way or to grow back, and a thread keeping copies past what it may
//! now, of inner nodes and of leaves. Of the pool's yield (D3912), the
//! pool held as if no session were in, a stall that yields nothing, a
//! quiet that takes nothing back, a yield never noted, and the group's
//! stall never read. Of the commit, each run written as it is read.

use super::super::super::{Mutation, Package};

/// The admission of connections.
const CONNECTIONS: &str = "src/memory/limit/connections.rs";
/// The unit test of an admission.
const ADMITTED: &str = "memory::limit::tests::logins_are_admitted_the_copies_giving_way_first";
/// The server's test of a login refused past what the memory holds.
const REFUSED: &str = "memory_limit::logins_past_what_the_memory_holds_are_refused";
/// The server's test of 256 connections under 512 MiB.
const MANY: &str = "memory_limit::many_connections_shrink_the_copies_and_are_admitted";
/// The pool's yield to the system's cache.
const PRESSURE: &str = "src/memory/limit/pressure.rs";
/// The unit test of the steps of the yield.
const STEPS: &str = "memory::limit::pressure::tests::a_stall_yields_and_quiet_takes_back";
/// The unit test of the yield noted on the budget.
const YIELD_HELD: &str = "memory::limit::pressure::tests::the_yield_is_noted_on_the_budget";

/// Each mechanism of the connections' memory and the commit's gathering
/// broken alone, and the tests that fail.
pub const CONNECTIONS_MEMORY: [Mutation; 13] = [
    Mutation {
        name: "connection-floor-uncharged",
        package: Package::Core,
        breaks: "a login reserves its connection's floor of the budget (RULES.md D3910)",
        file: CONNECTIONS,
        original: "        let floor = match budget.reserve(FLOOR_BYTES, CONNECTION_CHARGE) {\n",
        replacement: "        let floor = match budget.reserve(0, CONNECTION_CHARGE) {\n",
        integration: &[REFUSED, MANY],
        unit: &[ADMITTED],
    },
    Mutation {
        name: "connection-copies-unsized",
        package: Package::Core,
        breaks: "the copies each connection's thread may keep are what is free of the half the work grants do not share (RULES.md D3910)",
        file: CONNECTIONS,
        original: "        let mut copies = copies_of(free, grants, held.0);\n",
        replacement: "        let mut copies = copies_of(usize::MAX, 0, held.0);\n",
        integration: &[MANY],
        unit: &[ADMITTED],
    },
    Mutation {
        name: "connection-copies-kept-under-pressure",
        package: Package::Core,
        breaks: "a floor that does not fit takes the copies' room before the pool's (RULES.md D3910)",
        file: CONNECTIONS,
        original: "        if let Some(copies) = held.1.as_mut() {\n            copies.resize_anyway(0);\n        }\n        if let Ok(floor)",
        replacement: "        if let Ok(floor)",
        integration: &[],
        unit: &[ADMITTED],
    },
    Mutation {
        name: "connection-pool-never-gives",
        package: Package::Core,
        breaks: "a floor that does not fit once the copies gave way asks the pool to give way (RULES.md D3910)",
        file: CONNECTIONS,
        original: "        pool_gives();\n",
        replacement: "",
        integration: &[REFUSED],
        unit: &[ADMITTED],
    },
    Mutation {
        name: "connection-pool-never-grows-back",
        package: Package::Core,
        breaks: "a pool that gave way to the connections grows back as they leave (RULES.md D3910)",
        file: CONNECTIONS,
        original: "            pool_grows();\n",
        replacement: "",
        integration: &[REFUSED],
        unit: &[ADMITTED],
    },
    Mutation {
        name: "inner-copies-unshed",
        package: Package::Core,
        breaks: "a thread keeps no more copies of inner nodes than it may now (RULES.md D3910)",
        file: "src/engine/tree/inner.rs",
        original: "        if self.kept.len() > most {\n            self.shed(most);\n        }\n",
        replacement: "",
        integration: &[],
        unit: &["engine::tree::tests::copies::copies_past_what_a_thread_may_keep_are_dropped"],
    },
    Mutation {
        name: "leaf-copies-unshed",
        package: Package::Core,
        breaks: "a thread that may keep fewer leaves' copies than it holds reads them latched and drops them (RULES.md D3910)",
        file: "src/engine/tree/leaves.rs",
        original: "        if leaves.len() > places() {\n            return None;\n        }\n",
        replacement: "",
        integration: &[],
        unit: &["engine::tree::tests::leaf_copies::a_leaf_copy_past_what_a_thread_may_keep_is_dropped"],
    },
    Mutation {
        name: "pool-sessions-untaken",
        package: Package::Core,
        breaks: "the pool keeps the share the budget keeps once the sessions and the yield are taken off (RULES.md D3912)",
        file: CONNECTIONS,
        original: "    let left = budget.saturating_sub(connections.saturating_mul(SESSION_BYTES)).saturating_sub(yielded);\n",
        replacement: "    let left = budget;\n",
        integration: &[MANY],
        unit: &["memory::limit::tests::the_connections_the_memory_holds_are_sized_of_it"],
    },
    Mutation {
        name: "pool-stall-unyielded",
        package: Package::Core,
        breaks: "a stall past the target yields an eighth of what may still be yielded (RULES.md D3912)",
        file: PRESSURE,
        original: "        yielded.saturating_add(left.checked_div(SHRINK_PART).unwrap_or(0)).min(most)\n",
        replacement: "        yielded.min(most)\n",
        integration: &[],
        unit: &[STEPS, YIELD_HELD],
    },
    Mutation {
        name: "pool-yield-kept",
        package: Package::Core,
        breaks: "a second under half the target takes back a sixty-fourth of the budget (RULES.md D3912)",
        file: PRESSURE,
        original: "        yielded.saturating_sub(budget.checked_div(GROW_PART).unwrap_or(0))\n",
        replacement: "        yielded\n",
        integration: &[],
        unit: &[STEPS],
    },
    Mutation {
        name: "pool-yield-unnoted",
        package: Package::Core,
        breaks: "what the pool yields is noted on the budget the pool is held beside (RULES.md D3912)",
        file: PRESSURE,
        original: "        budget.yielded.store(after, Ordering::Release);\n",
        replacement: "",
        integration: &[],
        unit: &[YIELD_HELD],
    },
    Mutation {
        name: "pool-group-stall-unread",
        package: Package::Core,
        breaks: "the stall is the group's own where it can be read, the system's only else (RULES.md D3912)",
        file: PRESSURE,
        original: "    own.or_else(|| read(SYSTEM_PRESSURE))",
        replacement: "    own.and(None).or_else(|| read(SYSTEM_PRESSURE))",
        integration: &[],
        unit: &["memory::limit::pressure::tests::the_stall_is_read_of_the_group_or_the_system"],
    },
    Mutation {
        name: "shadow-runs-ungathered",
        package: Package::Core,
        breaks: "a commit of a shadowed file gathers its runs before it writes them, so past FILES.MAX_OPEN each file opens once for every 4 MiB (RULES.md D3911)",
        file: "src/disk/shadow/gather.rs",
        original: "const GATHERED_BYTES: usize = 4 << 20;\n",
        replacement: "const GATHERED_BYTES: usize = 0;\n",
        integration: &["file_manager::closing_past_the_limit_opens_each_file_a_few_times"],
        unit: &[],
    },
];
