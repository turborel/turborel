//! The mutations of the memory a server's connections are charged
//! (R-TEST-9, RULES.md D3910) and of a shadowed file's commit past
//! FILES.MAX_OPEN (D3911). Of the connections, a login's floor left
//! uncharged, the copies sized as if the budget were empty, a floor that
//! does not fit taking nothing from the copies, the pool never asked to
//! give way or to grow back, and a thread keeping copies past what it may
//! now, of inner nodes and of leaves. Of the commit, each run written as
//! it is read.

use super::super::super::{Mutation, Package};

/// The admission of connections.
const CONNECTIONS: &str = "src/memory/limit/connections.rs";
/// The unit test of an admission.
const ADMITTED: &str = "memory::limit::tests::logins_are_admitted_the_copies_giving_way_first";
/// The server's test of a login refused past what the memory holds.
const REFUSED: &str = "memory_limit::logins_past_what_the_memory_holds_are_refused";
/// The server's test of 256 connections under 512 MiB.
const MANY: &str = "memory_limit::many_connections_shrink_the_copies_and_are_admitted";

/// Each mechanism of the connections' memory and the commit's gathering
/// broken alone, and the tests that fail.
pub const CONNECTIONS_MEMORY: [Mutation; 8] = [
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
        breaks: "the copies each connection's thread may keep are what the budget leaves beside a room (RULES.md D3910)",
        file: CONNECTIONS,
        original: "        let mut copies = copies_of(free, limit.checked_div(ROOM_PART).unwrap_or(0), held.0);\n",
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
