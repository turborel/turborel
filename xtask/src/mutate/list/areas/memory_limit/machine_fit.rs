//! The mutations of the defaults a server sizes of its machine (R-TEST-9,
//! RULES.md D3700 to D3704). Of the memory, the least of the container's
//! limit and the physical memory turned, version 1's most taken for a
//! limit, the word of what bounds lost, and the pool's, the work area's
//! and the system cache's shares of the limit each lost. Of the
//! descriptors, the files sized as if no connection held one, the room
//! for connections unchecked and its refusal named as the limit of
//! connections, and a flush that writes pages in the order they were
//! made dirty. Of the watch, a look that waits in the socket's mode.

use super::super::super::{Mutation, Package};

/// The limit read and what is sized of it.
const LIMIT: &str = "src/memory/limit.rs";
/// The unit test of what is sized of a limit.
const SIZED: &str = "memory::limit::tests::what_follows_the_limit_is_sized_of_it";
/// The integration test of what is sized of a limit.
const FOLLOWED: &str = "memory_limit::what_follows_a_limit_is_sized_of_it";
/// The server's test of a connection refused past the descriptors' room.
const ROOM: &str = "connections::connections_past_the_descriptors_room_are_refused";

/// Each default sized of the machine broken alone, and the tests that
/// fail.
pub const MACHINE_FIT: [Mutation; 11] = [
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
        original: "    let work = part(WORK_PART).min(crate::spill::DEFAULT_WORK_MEMORY);\n",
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
        name: "descriptors-connections-uncounted",
        package: Package::Server,
        breaks: "FILES.MAX_OPEN's default is what the connections, three descriptors each, and the threads leave (RULES.md D3703)",
        file: "server/src/descriptors.rs",
        original: "    let held = sharers.connections.saturating_mul(PER_CONNECTION).saturating_add(sharers.threads()).saturating_add(RESERVE);\n",
        replacement: "    let held = sharers.threads().saturating_add(RESERVE);\n",
        integration: &[ROOM],
        unit: &["descriptors::tests::the_files_are_what_the_connections_and_threads_leave"],
    },
    Mutation {
        name: "descriptors-room-unchecked",
        package: Package::Server,
        breaks: "a connection past what the descriptors leave room for is refused, whatever SERVER.MAX_CONNECTIONS allows (RULES.md D3703)",
        file: "server/src/server.rs",
        original: "    (set.min(room), room < set)\n",
        replacement: "    (set, false)\n",
        integration: &[ROOM],
        unit: &[],
    },
    Mutation {
        name: "descriptors-refusal-unnamed",
        package: Package::Server,
        breaks: "a connection refused for the descriptors is told the limit of open files bounds it (RULES.md D3703)",
        file: "server/src/server.rs",
        original: "            let why = if self.by_descriptors { too_few_descriptors() } else { too_many() };\n",
        replacement: "            let why = too_many();\n",
        integration: &[ROOM],
        unit: &[],
    },
    Mutation {
        name: "watch-look-waits",
        package: Package::Server,
        breaks: "a look for a client gone returns at once whatever the socket's mode, so it needs no thread of the blocking pool (RULES.md D3704)",
        file: "server/src/transport/watch.rs",
        original: "const MSG_DONTWAIT: Option<i32> = Some(0x40_i32);\n",
        replacement: "const MSG_DONTWAIT: Option<i32> = Some(0_i32);\n",
        integration: &[],
        unit: &["transport::watch::tests::a_look_returns_at_once_whatever_the_socket_waits"],
    },
    Mutation {
        name: "flush-unsorted",
        package: Package::Core,
        breaks: "a flush writes each file's pages together, so it opens each file once past FILES.MAX_OPEN (RULES.md D3703)",
        file: "src/disk/buffer/pool/dirty.rs",
        original: "        listed.sort_by_cached_key(|&index| self.frames.get(index).and_then(Frame::key).map(|key| (key.file.0, key.id)));\n",
        replacement: "",
        integration: &[],
        unit: &["disk::buffer::pool::dirty::tests::a_flush_opens_each_file_once_past_the_limit"],
    },
];
