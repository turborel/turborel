//! The mutations of the defaults a server sizes of its machine (R-TEST-9,
//! RULES.md D3700 to D3704). Of the memory, the least of the container's
//! limit and the physical memory turned, version 1's most taken for a
//! limit, the word of what bounds lost, and the pool's, the work area's
//! and the system cache's shares of the limit each lost. Of the
//! descriptors, the files sized as if no connection held one, the room
//! for connections unchecked and its refusal named as the limit of
//! connections, and a flush that writes pages in the order they were
//! made dirty. Of the watch, a look that waits in the socket's mode. Of
//! the limit of open files (D3708), HARD taken past macOS's bound, no
//! nearest tried after a refusal, a refusal untold, the limit not taken
//! as the program starts, a word of the setting refused, a file of
//! scheduling counts counted for each thread that reads a clock, and the
//! system's call that sets the limit given its two halves turned. Of the
//! threads' clocks (D3709), a clock registered never read, and a thread's
//! statements reading their file after one is.

use super::super::super::{Mutation, Package};

/// The limit read and what is sized of it.
const LIMIT: &str = "src/memory/limit.rs";
/// The unit test of what is sized of a limit.
const SIZED: &str = "memory::limit::tests::what_follows_the_limit_is_sized_of_it";
/// The integration test of what is sized of a limit.
const FOLLOWED: &str = "memory_limit::what_follows_a_limit_is_sized_of_it";
/// The server's choice of the limit of open files to take.
const RAISE: &str = "server/src/descriptors/raise.rs";
/// The unit test of the limits tried.
const TRIES: &str = "descriptors::raise::tests::each_value_tries_what_it_asks_then_the_nearest";
/// The server's test of a connection refused past the descriptors' room.
const ROOM: &str = "connections::connections_past_the_descriptors_room_are_refused";

/// Each default sized of the machine broken alone, and the tests that
/// fail.
pub const MACHINE_FIT: [Mutation; 20] = [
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
        name: "descriptors-connections-uncounted",
        package: Package::Server,
        breaks: "FILES.MAX_OPEN's default is what the connections, two descriptors each, and the threads leave (RULES.md D3703)",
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
    Mutation {
        name: "open-files-hard-uncapped",
        package: Package::Server,
        breaks: "HARD raises the soft limit to the hard one no higher than macOS's kern.maxfilesperproc (RULES.md D3708)",
        file: RAISE,
        original: "        Asked::Hard => capped,\n",
        replacement: "        Asked::Hard => now.hard,\n",
        integration: &[],
        unit: &[TRIES],
    },
    Mutation {
        name: "open-files-no-nearest",
        package: Package::Server,
        breaks: "a limit the system refuses is followed by the nearest it allows (RULES.md D3708)",
        file: RAISE,
        original: "        tries.push(near);\n",
        replacement: "",
        integration: &[],
        unit: &[TRIES],
    },
    Mutation {
        name: "open-files-refusal-untold",
        package: Package::Server,
        breaks: "a limit the system refused is told, though a nearer one was taken (RULES.md D3708)",
        file: RAISE,
        original: "            Ok(()) => return (limits, refused),\n",
        replacement: "            Ok(()) => return (limits, None),\n",
        integration: &[],
        unit: &["descriptors::raise::tests::what_the_system_refuses_is_told_and_the_nearest_taken"],
    },
    Mutation {
        name: "open-files-not-taken",
        package: Package::Turboreld,
        breaks: "the program takes the limit of open files its setting asks as it starts, and tells it (RULES.md D3708)",
        file: "turboreld/src/lib.rs",
        original: "    if let Some(soft) = turborel_server::descriptors::take_limit(server.database()) {\n",
        replacement: "    if let Some(soft) = turborel_server::descriptors::take_limit(&turborel::db::Database::new()) {\n",
        integration: &["open_files::the_program_takes_the_limit_of_open_files_asked"],
        unit: &[],
    },
    Mutation {
        name: "word-or-integer-word-refused",
        package: Package::Core,
        breaks: "a setting of a word or a number takes its words, in any case (RULES.md D3708)",
        file: "src/settings.rs",
        original: "            if let Some(word) = given.map(canonical).filter(|w| words.contains(&w.as_str())) {\n",
        replacement: "            if let Some(word) = given.map(canonical).filter(|w| words.is_empty() && w.is_empty()) {\n",
        integration: &[],
        unit: &["settings::tests::a_value_of_a_word_or_a_number_is_either"],
    },
    Mutation {
        name: "thread-file-always-counted",
        package: Package::Server,
        breaks: "a thread whose clock the system crate reads holds no file of scheduling counts, so none is counted of the descriptors (RULES.md D3703, D3709)",
        file: "server/src/descriptors.rs",
        original: "const PER_THREAD: usize = if turborel_os::THREAD_CLOCKS || !cfg!(target_os = \"linux\") { 0 } else { 1 };\n",
        replacement: "const PER_THREAD: usize = 1;\n",
        integration: &[],
        unit: &["descriptors::tests::the_files_are_what_the_connections_and_threads_leave"],
    },
    Mutation {
        name: "open-files-halves-turned",
        package: Package::Os,
        breaks: "the soft limit set is the soft one and the hard the hard one (RULES.md D3708)",
        file: "os/src/files.rs",
        original: "        let limit = Rlimit { cur: raw(limits.soft), max: raw(limits.hard) };\n",
        replacement: "        let limit = Rlimit { cur: raw(limits.hard), max: raw(limits.soft) };\n",
        integration: &[],
        unit: &["tests::the_limit_of_open_files_is_read_and_set"],
    },
    Mutation {
        name: "thread-clock-unread",
        package: Package::Core,
        breaks: "a database's threads read the clock a program registered, not their files (RULES.md D3709)",
        file: "src/threads/clocks.rs",
        original: "        let named = given.and_then(|clock| {\n",
        replacement: "        let named = given.filter(|_| false).and_then(|clock| {\n",
        integration: &[],
        unit: &["threads::clocks::tests::a_clock_registered_reads_the_threads_clocked_after"],
    },
    Mutation {
        name: "thread-clock-not-given",
        package: Package::Core,
        breaks: "a thread's statements read the clock its database's clocks were given, with no file (RULES.md D3709)",
        file: "src/threads/meter.rs",
        original: "    let _ = GIVEN.try_with(|g| g.replace(Some((clock, id))));\n",
        replacement: "    drop((clock, id));\n",
        integration: &[],
        unit: &["threads::meter::tests::a_thread_given_a_clock_reads_it"],
    },
];
