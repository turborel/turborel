//! The mutations of what moves while a database runs (RULES.md R-TEST-9,
//! D2520, D2521). They take away the walk of a control group's parents,
//! the count of a range of processors, the news of a count changed, the
//! count as EXECUTOR.WORKERS of 0 reads it, the defaults that follow it
//! as a setting changes, on a server and on SIGHUP, the frames a pool
//! grows by and the budget a shrink gives back, a dirty frame's write
//! before it is let go, a frame lent rather than a claim refused, the
//! growth refused before a setting changes, and a cache's bound moved.

use super::super::{Mutation, Package};

/// The processors counted.
const PROCESSORS: &str = "src/threads/processors.rs";
/// The set of processors the process may run on.
const ALLOWED: &str = "src/threads/processors/allowed.rs";
/// The unit test of the set of processors, of the threads allowed many,
/// the start and the cpuset.
const SET: &str = "threads::processors::allowed::tests::the_set_is_of_the_threads_allowed_many_or_else_the_start";
/// A pool's size changed.
const RESIZE: &str = "src/disk/buffer/pool/resize.rs";
/// What a change of settings moves.
const LIVE: &str = "src/db/settings/live.rs";
/// The unit test of the processors counted from the system's files.
const QUOTA: &str = "threads::processors::tests::the_quota_is_the_least_of_a_group_and_its_parents";
/// The server's test of SERVER.WORKERS following the count.
const FOLLOWED: &str = "settings::the_servers_settings_are_the_databases";

/// Each mechanism of the sizes moved while a database runs broken alone,
/// and the tests that fail.
pub const LIVE_SIZES: [Mutation; 19] = [
    Mutation {
        name: "processor-quota-parents-unwalked",
        package: Package::Core,
        breaks: "a control group's quota is the least of its own and each parent's (RULES.md D2520)",
        file: PROCESSORS,
        original: "        at.truncate(cut);\n",
        replacement: "        at.truncate(cut);\n        break;\n",
        integration: &[],
        unit: &[QUOTA],
    },
    Mutation {
        name: "processor-range-short",
        package: Package::Core,
        breaks: "a range of processors counts each of them, its ends with it (RULES.md D2520)",
        file: ALLOWED,
        original: "last.saturating_sub(first).saturating_add(1)",
        replacement: "last.saturating_sub(first)",
        integration: &[],
        unit: &["threads::processors::tests::the_affinity_is_counted_from_the_status"],
    },
    Mutation {
        name: "processor-threads-first-only",
        package: Package::Core,
        breaks: "the processors any thread of the process may run on are joined (RULES.md D3070)",
        file: ALLOWED,
        original: "            named = true;\n        }\n",
        replacement: "            named = true;\n        }\n        break;\n",
        integration: &[],
        unit: &["threads::processors::allowed::tests::the_threads_affinities_are_joined"],
    },
    Mutation {
        name: "processor-start-forgotten",
        package: Package::Core,
        breaks: "a process whose threads are each held to one processor has those it started on (RULES.md D3070)",
        file: ALLOWED,
        original: "        (true, false) => started,\n",
        replacement: "        (true, false) => &held.all[..],\n",
        integration: &[],
        unit: &[SET],
    },
    Mutation {
        name: "processor-placed-counted",
        package: Package::Core,
        breaks: "a thread held to one processor is placed there and says nothing of what the process may use (RULES.md D3070)",
        file: ALLOWED,
        original: "        if count(spans) > 1 {\n",
        replacement: "        if count(spans) > 0 {\n",
        integration: &[],
        unit: &[SET],
    },
    Mutation {
        name: "processor-cpuset-ignored",
        package: Package::Core,
        breaks: "the set of processors is within the control group's cpuset (RULES.md D3070)",
        file: ALLOWED,
        original: "        Some(given) => common(set, given),\n",
        replacement: "        Some(_) => set.to_vec(),\n",
        integration: &[],
        unit: &[SET],
    },
    Mutation {
        name: "processor-change-untold",
        package: Package::Core,
        breaks: "a count changed is told, so what follows it follows (RULES.md D2520)",
        file: PROCESSORS,
        original: "(self.count.swap(now, Ordering::AcqRel) != now).then_some(now)",
        replacement: "self.count.swap(now, Ordering::AcqRel).checked_sub(now).and(None)",
        integration: &[],
        unit: &["threads::processors::tests::a_simulated_count_is_asked_and_followed"],
    },
    Mutation {
        name: "workers-of-none-fixed",
        package: Package::Core,
        breaks: "EXECUTOR.WORKERS of 0 plans by the processors counted (RULES.md D2520, D682)",
        file: "src/physical/parallel/threads.rs",
        original: "        0 => db.jobs.processors().get(),",
        replacement: "        0 => 1,",
        integration: &[],
        unit: &["physical::parallel::tests::workers_of_none_set_are_the_processors_counted"],
    },
    Mutation {
        name: "setting-change-counts-nothing",
        package: Package::Server,
        breaks: "a change of settings counts the processors again, and the defaults that follow them follow (RULES.md D2520)",
        file: LIVE,
        original: "            self.follow_count(st)?;\n",
        replacement: "",
        integration: &[FOLLOWED],
        unit: &[],
    },
    Mutation {
        name: "server-workers-fixed",
        package: Package::Server,
        breaks: "SERVER.WORKERS's default follows the processors counted (RULES.md D2520)",
        file: "server/src/settings.rs",
        original: "    db.follow_processors(WORKERS, WORKERS_PER_PROCESSOR, MAX_WORKERS)\n",
        replacement: "    Ok(())\n",
        integration: &[FOLLOWED],
        unit: &[],
    },
    Mutation {
        name: "sighup-counts-nothing",
        package: Package::Turboreld,
        breaks: "SIGHUP has each database served count its processors again (RULES.md D2520)",
        file: "turboreld/src/signals.rs",
        original: "                members.recount();\n",
        replacement: "",
        integration: &["program::sighup_counts_the_processors_again"],
        unit: &[],
    },
    Mutation {
        name: "pool-growth-unused",
        package: Package::Core,
        breaks: "the frames a pool grows by are empty for the next pages (RULES.md D2521)",
        file: RESIZE,
        original: "        lock_builtin(&self.empty).extend(back.into_iter().chain(before..frames).rev());\n",
        replacement: "",
        integration: &[],
        unit: &["disk::buffer::pool::resize::tests::a_pool_grows_in_place_within_its_budget"],
    },
    Mutation {
        name: "pool-shrink-keeps-budget",
        package: Package::Core,
        breaks: "a pool shrunk gives its bytes back to the budget at once (RULES.md D2521)",
        file: RESIZE,
        original: "            held.resize_anyway(frames.saturating_mul(page));\n",
        replacement: "",
        integration: &[],
        unit: &["disk::buffer::pool::resize::tests::a_pool_shrinks_without_taking_a_page_held"],
    },
    Mutation {
        name: "pool-shrink-drops-dirty",
        package: Package::Core,
        breaks: "a dirty frame past a shrunk bound is written back before it is let go (RULES.md D2521)",
        file: RESIZE,
        original: "        if frame.dirty.load(Ordering::Acquire) || frame.owed.load(Ordering::Acquire) {",
        replacement: "        if frame.owed.load(Ordering::Acquire) {",
        integration: &[],
        unit: &["disk::buffer::pool::resize::tests::a_pool_shrinks_without_taking_a_page_held"],
    },
    Mutation {
        name: "pool-shrunk-refuses",
        package: Package::Core,
        breaks: "a claim finding every frame below a shrunk bound held takes a frame let go (RULES.md D2521)",
        file: RESIZE,
        original: "        lock_builtin(&self.sized.retired).pop()\n",
        replacement: "        None\n",
        integration: &[],
        unit: &["disk::buffer::pool::resize::tests::a_shrunk_pool_lends_a_frame_rather_than_refuse"],
    },
    Mutation {
        name: "pool-growth-recorded-first",
        package: Package::Core,
        breaks: "a growth the budget cannot grant is refused before the setting changes (RULES.md D2521)",
        file: LIVE,
        original: "        if !made || reserved.saturating_add(more) <= limit {",
        replacement: "        if !made || reserved.saturating_add(more) <= limit || more > 0 {",
        integration: &["creation::the_pool_is_given_as_the_database_opens"],
        unit: &[],
    },
    Mutation {
        name: "memory-pool-unmoved",
        package: Package::Core,
        breaks: "the pool of a database in memory, once made, moves with STORAGE.POOL_BYTES (RULES.md D2521)",
        file: "src/engine.rs",
        original: "            pool.resize(bytes)?;\n",
        replacement: "",
        integration: &["creation::a_pool_in_memory_takes_a_change_at_once"],
        unit: &[],
    },
    Mutation {
        name: "cache-bound-lowered-keeps",
        package: Package::Core,
        breaks: "a cache's bound lowered lets go of what it read past it at once (RULES.md D2521)",
        file: "src/disk/store/cache.rs",
        original: "        lock_builtin(&self.slots).shrink_to(limit.saturating_sub(self.dirty.load(Ordering::Acquire)));\n",
        replacement: "",
        integration: &[],
        unit: &["disk::store::cache::tests::a_caches_bound_moves"],
    },
    Mutation {
        name: "store-cache-unmoved",
        package: Package::Core,
        breaks: "a store's cache takes STORAGE.CACHE_BYTES while the database runs (RULES.md D2521)",
        file: "src/disk/store.rs",
        original: "        self.shared.cache.set_limit(bytes);\n",
        replacement: "",
        integration: &["store::a_stores_cache_moves_with_its_setting"],
        unit: &[],
    },
];
