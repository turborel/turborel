//! The mutations of the memory limit a database follows while it runs
//! (RULES.md R-TEST-9, D2960 to D2965). They take away the walk of a
//! control group's parents, the budget's and the pool's shares of the
//! limit, the defaults that follow it, the job asked as it changes, the
//! grace a fall keeps, held and ended, memory given back, why a limit was
//! not read, a server's share of it, a database served counted in it, the
//! budget SERVER shows, the purge's answer, a change the setting made
//! taken by the job from what set it (D3323), and a reread or an apply of
//! the settings that does not wait for a change another thread claimed
//! (D3324), a grace held with no transaction open (D3326), the shares of
//! the limit lost as a database is opened again in place (D3460), and a
//! budget lowered before its pools shrink (D3480).

use super::super::{Mutation, Package};

pub mod connections_memory;
pub mod machine_fit;
pub mod replica_memory;

/// The limit read and what is sized of it.
const LIMIT: &str = "src/memory/limit.rs";
/// What follows a change of the limit.
const FOLLOW: &str = "src/db/settings/memory.rs";
/// The unit test of what is sized of a limit.
const SIZED: &str = "memory::limit::tests::what_follows_the_limit_is_sized_of_it";
/// The unit test that a value set is held to the limit.
const HELD: &str = "memory::limit::tests::a_value_set_is_held_to_the_limit";
/// The integration test of what is sized of a limit.
const FOLLOWED: &str = "memory_limit::what_follows_a_limit_is_sized_of_it";
/// The integration test of the grace.
const GRACE: &str = "memory_limit::a_transaction_under_way_keeps_the_memory_it_had";
/// The integration test of a limit changed under load.
const LOAD: &str = "memory_limit::a_limit_changed_under_load_fails_no_statement";
/// The server's test of the shares and SERVER.
const SHARED: &str = "memory_limit::served_databases_share_the_limit_and_show_it";

/// Each mechanism of the memory limit followed broken alone, and the
/// tests that fail.
pub const MEMORY_LIMIT: [Mutation; 20] = [
    Mutation {
        name: "memory-limit-parents-unwalked",
        package: Package::Core,
        breaks: "a control group's memory limit is the least of its own and each parent's (RULES.md D2960)",
        file: LIMIT,
        original: "        at.truncate(cut);\n",
        replacement: "        at.truncate(cut);\n        break;\n",
        integration: &[],
        unit: &["memory::limit::tests::the_limit_is_the_least_of_a_group_and_its_parents"],
    },
    Mutation {
        name: "memory-budget-the-whole-limit",
        package: Package::Core,
        breaks: "the budget under a limit is three quarters of it, a quarter left the process's own (RULES.md D2961)",
        file: LIMIT,
        original: "    limit.checked_div(LIMIT_PARTS).unwrap_or(0).saturating_mul(BUDGET_PARTS)",
        replacement: "    limit",
        integration: &[FOLLOWED],
        unit: &[SIZED],
    },
    Mutation {
        name: "memory-pool-set-unheld",
        package: Package::Core,
        breaks: "a pool set past half the budget under a limit is held to half (RULES.md D2961)",
        file: LIMIT,
        original: "pool: set.pool.min(cap),",
        replacement: "pool: set.pool,",
        integration: &[FOLLOWED],
        unit: &[HELD],
    },
    Mutation {
        name: "memory-budget-default-unfollowed",
        package: Package::Core,
        breaks: "the budget's default follows the limit as it changes (RULES.md D2961)",
        file: FOLLOW,
        original: "        self.settings.set_default(MEMORY_BUDGET_BYTES, &whole(defaults.budget))?;\n",
        replacement: "",
        integration: &[FOLLOWED],
        unit: &[],
    },
    Mutation {
        name: "memory-watch-unasked",
        package: Package::Core,
        breaks: "a change of the limit asks the job that reads it again each second (RULES.md D2960)",
        file: FOLLOW,
        original: "        self.request_memory_watch();\n",
        replacement: "",
        integration: &["memory_limit::a_raised_limit_grows_the_pool_within_seconds"],
        unit: &[],
    },
    Mutation {
        name: "memory-grace-ignored",
        package: Package::Core,
        breaks: "a reservation is granted up to the grace a fall of the limit keeps (RULES.md D2962)",
        file: "src/memory.rs",
        original: "(self.limit().max(self.grace()), Undoing::active())",
        replacement: "(self.limit(), Undoing::active())",
        integration: &[GRACE],
        unit: &["memory::tests::a_grace_grants_up_to_the_limit_before"],
    },
    Mutation {
        name: "memory-grace-never-held",
        package: Package::Core,
        breaks: "a fall of the limit keeps the budget before as a grace (RULES.md D2962)",
        file: FOLLOW,
        original: "        st.memory.hold_grace(st.memory.limit());\n",
        replacement: "",
        integration: &[GRACE],
        unit: &[],
    },
    Mutation {
        name: "memory-grace-never-ends",
        package: Package::Core,
        breaks: "the grace ends once the transactions open as the limit fell have ended (RULES.md D2962)",
        file: FOLLOW,
        original: "                st.memory.end_grace();\n",
        replacement: "",
        integration: &[GRACE, LOAD],
        unit: &[],
    },
    Mutation {
        name: "memory-never-given-back",
        package: Package::Core,
        breaks: "the source is asked to give memory back as the limit falls and the pools settle (RULES.md D2962)",
        file: FOLLOW,
        original: "            source.give_back();\n",
        replacement: "",
        integration: &[LOAD],
        unit: &[],
    },
    Mutation {
        name: "memory-refusal-unshown",
        package: Package::Core,
        breaks: "why a limit could not be read is shown and told, a warning (RULES.md D2960, D2963)",
        file: FOLLOW,
        original: "refused: Some(e.msg) }",
        replacement: "refused: None }",
        integration: &["memory_limit::a_limit_not_read_is_told_and_followed_as_none"],
        unit: &[],
    },
    Mutation {
        name: "memory-share-the-whole",
        package: Package::Server,
        breaks: "each database a server serves follows an equal share of the limit (RULES.md D2965)",
        file: "server/src/databases/memory.rs",
        original: "bytes.checked_div(served).unwrap_or(bytes)",
        replacement: "bytes",
        integration: &[SHARED],
        unit: &[],
    },
    Mutation {
        name: "memory-served-unshared",
        package: Package::Server,
        breaks: "a database served beside the default follows its share as it is served (RULES.md D2965)",
        file: "server/src/databases.rs",
        original: "state: State::Open(served) });\n        self.share_memory(&db);\n",
        replacement: "state: State::Open(served) });\n",
        integration: &[SHARED],
        unit: &[],
    },
    Mutation {
        name: "memory-budget-shown-reserved",
        package: Package::Server,
        breaks: "SERVER shows the budget, not what is reserved of it (RULES.md D2963)",
        file: "server/src/shown/server.rs",
        original: "            bytes(memory.budget),\n",
        replacement: "            bytes(memory.reserved),\n",
        integration: &[SHARED],
        unit: &[],
    },
    Mutation {
        name: "jemalloc-purge-answer-turned",
        package: Package::Jemalloc,
        breaks: "a purge says whether jemalloc purged (RULES.md D2964)",
        file: "jemalloc/src/lib.rs",
        original: "    done == 0\n",
        replacement: "    done != 0\n",
        integration: &[],
        unit: &["tests::a_purge_gives_freed_pages_back"],
    },
    Mutation {
        name: "memory-job-takes-setting",
        package: Package::Core,
        breaks: "the job follows a change MEMORY.LIMIT_BYTES made, so a set may return before it is told (RULES.md D3323)",
        file: FOLLOW,
        original: "} else if read.source != SOURCE_SETTING && followed.source != SOURCE_SETTING {",
        replacement: "} else if read.source.is_empty() || !followed.source.is_empty() {",
        integration: &["memory_limit::a_change_of_the_limit_setting_is_followed_by_what_set_it"],
        unit: &[],
    },
    Mutation {
        name: "memory-reread-unwaited",
        package: Package::Core,
        breaks: "a reread finding the limit followed returns before the thread that claimed the change applies it (RULES.md D3324)",
        file: FOLLOW,
        original: "            let _turn = self.background().follow.claim();\n",
        replacement: "",
        integration: &["memory_limit::a_reread_waits_for_a_change_another_thread_claimed"],
        unit: &[],
    },
    Mutation {
        name: "memory-apply-unwaited",
        package: Package::Core,
        breaks: "an apply of the settings sizes the budget while another thread's claim is held, not in turn (RULES.md D3324, D3480)",
        file: LIMIT,
        original: "        while claims.iter().any(|t| *t != me) {\n",
        replacement: "        while claims.iter().any(|t| *t != me) && false {\n",
        integration: &["memory_limit::a_set_waits_for_a_change_another_thread_claimed"],
        unit: &[],
    },
    Mutation {
        name: "memory-grace-unheld",
        package: Package::Core,
        breaks: "a fall with no transaction open holds a grace no job may end before the next fall (RULES.md D3326)",
        file: FOLLOW,
        original: "        held.extend(fresh);\n        if held.is_empty() {\n            st.memory.end_grace();\n        }",
        replacement: "        held.extend(fresh);",
        integration: &["memory_limit::a_fall_with_no_transaction_open_holds_no_grace"],
        unit: &[],
    },
    Mutation {
        name: "memory-defaults-lost-on-reopen",
        package: Package::Core,
        breaks: "a reopen in place takes the built-in budget and pool though the limit followed is larger (RULES.md D3460)",
        file: "src/db/database/service.rs",
        original: "        state.follow_defaults()?;\n",
        replacement: "",
        integration: &["memory_limit::a_database_opened_again_in_place_keeps_the_limits_shares"],
        unit: &[],
    },
    Mutation {
        name: "memory-budget-falls-before-pools",
        package: Package::Core,
        breaks: "a budget that falls takes its limit once the pools have shrunk, refusing no spill area between (RULES.md D3480)",
        file: "src/db/settings.rs",
        original: "        if !falls {\n            st.memory.set_limit(sizes.budget);\n        }\n",
        replacement: "        st.memory.set_limit(sizes.budget);\n",
        integration: &["memory_limit::a_spill_area_reserved_as_the_budget_falls_is_granted"],
        unit: &[],
    },
];
