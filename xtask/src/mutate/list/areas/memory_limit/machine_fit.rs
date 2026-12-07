//! The mutations of the memory defaults a server sizes of its machine
//! (R-TEST-9, RULES.md D3700, D3701). The least of the container's limit
//! and the physical memory turned, version 1's most taken for a limit,
//! the word of what bounds lost, the pool's, the work area's and the
//! system cache's shares of the limit each lost, and an ending service's
//! pool keeping its share as a database opens again in place.

use super::super::super::{Mutation, Package};

/// The limit read and what is sized of it.
const LIMIT: &str = "src/memory/limit.rs";
/// The unit test of what is sized of a limit.
const SIZED: &str = "memory::limit::tests::what_follows_the_limit_is_sized_of_it";
/// The integration test of what is sized of a limit.
const FOLLOWED: &str = "memory_limit::what_follows_a_limit_is_sized_of_it";
/// Each default sized of the machine broken alone, and the tests that
/// fail.
pub const MACHINE_FIT: [Mutation; 7] = [
    Mutation {
        name: "machine-bound-turned",
        package: Package::Core,
        breaks: "the machine's limit is the least of its container's and its physical memory (RULES.md D3700)",
        file: "src/memory/limit/machine.rs",
        original: "            if limit <= bytes {\n",
        replacement: "            if limit >= bytes {\n",
        integration: &[],
        unit: &["memory::limit::machine::tests::the_machine_s_limit_is_the_least_of_its_bounds"],
    },
    Mutation {
        name: "memory-v1-none-a-limit",
        package: Package::Core,
        breaks: "version 1's page counter's most, from 2^62 on, is no limit (RULES.md D3700)",
        file: LIMIT,
        original: ".parse().ok().filter(|&n| n < V1_NONE)",
        replacement: ".parse().ok()",
        integration: &[],
        unit: &["memory::limit::tests::version_one_s_limit_is_read_too"],
    },
    Mutation {
        name: "memory-bound-word-lost",
        package: Package::Core,
        breaks: "a source of several bounds is shown as the one that bounds it now (RULES.md D3700)",
        file: "src/db/settings/memory.rs",
        original: "        match source.bound() {\n",
        replacement: "        match source.limit().map(|limit| (limit, source.kind())) {\n",
        integration: &["memory_limit::a_limit_is_shown_as_what_bounds_it"],
        unit: &[],
    },
    Mutation {
        name: "memory-pool-an-eighth",
        package: Package::Core,
        breaks: "the pool's default under a limit is a third of the budget, a quarter of the limit (RULES.md D3701)",
        file: LIMIT,
        original: "pool: part(POOL_BUDGET_PART),",
        replacement: "pool: part(CACHE_PART),",
        integration: &[FOLLOWED],
        unit: &[SIZED],
    },
    Mutation {
        name: "memory-work-fixed",
        package: Package::Core,
        breaks: "the work area's default under a limit is a sixteenth of the budget, at most 256 MiB (RULES.md D3701)",
        file: LIMIT,
        original: "    let work = work_share(budget).min(crate::spill::DEFAULT_WORK_MEMORY);\n",
        replacement: "    let work = crate::spill::DEFAULT_WORK_MEMORY;\n",
        integration: &[FOLLOWED],
        unit: &[SIZED],
    },
    Mutation {
        name: "memory-system-cache-whole-limit",
        package: Package::Core,
        breaks: "the system's cache priced under a limit is what the budget leaves of it (RULES.md D3701)",
        file: LIMIT,
        original: "system_cache: limit.saturating_sub(budget) }",
        replacement: "system_cache: limit }",
        integration: &[FOLLOWED],
        unit: &[SIZED],
    },
    Mutation {
        name: "reopen-pool-share-kept",
        package: Package::Turboreld,
        breaks: "a database opened again in place gives its ending service's pool's share back before the next is made (RULES.md D3701)",
        file: "src/db/standby/reopen.rs",
        original: "            let _kept = data.resize(0);\n",
        replacement: "",
        integration: &["grouped::a_program_made_a_group_in_place_is_taken_out_and_grows_back"],
        unit: &[],
    },
];
