//! The mutations of a running statement's progress (RULES.md D2640 to
//! D2645, D4215): the count kept by stripe, the nodes that count and
//! their estimates, the telling by batch, an index's build, a load, the
//! view's visibility, the rows the members of a replica group tell, and
//! the listing that ends with the statement's hold.

use super::{Mutation, Package};

/// The core's test of a scan held between its batches.
const HELD: &str = "statement_progress::scans::a_held_scan_shows_its_rows_rising";
/// The core's test of a sort.
const SORT: &str = "statement_progress::scans::a_sort_counts_the_rows_it_takes";
/// The core's test of a load.
const LOAD: &str = "statement_progress::scans::a_load_counts_the_rows_it_writes";
/// The core's test of an index's build of each method.
const BUILD: &str = "statement_progress::builds::an_index_build_of_each_method_counts_its_rows";
/// The server's test of the view and who sees it.
const SEEN: &str = "progress::a_held_scan_shows_its_progress_to_who_may_see_it";
/// The server's test of a spread part's members.
const MEMBERS: &str = "spread::progressed::a_spread_part_shows_each_members_rows";
/// The core's unit test of a statement's progress let go.
const LET_GO: &str = "exec::progress::tests::a_statement_let_go_shows_no_progress_while_its_counts_live_on";
/// The core's unit test of the telling by batch.
const TOLD: &str = "physical::watch::tests::progress_is_told_by_batch";

/// The mutations of a statement's progress, in the order they run.
pub const PROGRESS: [Mutation; 17] = [
    Mutation {
        name: "summed-zero-adds",
        package: Package::Core,
        breaks: "a striped count adds only what is zero, so it counts nothing",
        file: "src/sync/summed.rs",
        original: ".filter(|(_, n)| *n != 0)",
        replacement: ".filter(|(_, n)| *n == 0)",
        integration: &[],
        unit: &["sync::summed::tests::counts_kept_together_sum_apart"],
    },
    Mutation {
        name: "summed-no-stripe",
        package: Package::Core,
        breaks: "a striped count asked for no stripe keeps none, and loses what is added",
        file: "src/sync/summed.rs",
        original: "if stripes <= 1 {",
        replacement: "if stripes == 1 {",
        integration: &[],
        unit: &["sync::summed::tests::a_summed_count_reads_all_its_threads_added"],
    },
    Mutation {
        name: "progress-sort-uncounted",
        package: Package::Core,
        breaks: "a sort counts none of the rows it takes",
        file: "src/exec/progress.rs",
        original: "        Plan::Sort { input, watch, .. } => Some((\"Sort\", input.est(), watch)),",
        replacement: "        Plan::Sort { .. } => None,",
        integration: &[SORT],
        unit: &[],
    },
    Mutation {
        name: "progress-no-estimate",
        package: Package::Core,
        breaks: "a node shows no estimate where the planner made one",
        file: "src/exec/progress.rs",
        original: "est.filter(|e| e.is_finite())",
        replacement: "est.filter(|_| false)",
        integration: &[HELD],
        unit: &[],
    },
    Mutation {
        name: "progress-told-each-row",
        package: Package::Core,
        breaks: "a thread tells its node's count at each row, not once a batch",
        file: "src/physical/watch.rs",
        original: "            if self.pending >= TOLD_EVERY {",
        replacement: "            if self.pending >= 1 {",
        integration: &[],
        unit: &[TOLD],
    },
    Mutation {
        name: "progress-rest-untold",
        package: Package::Core,
        breaks: "what a thread did short of a batch is never told",
        file: "src/physical/watch.rs",
        original: "    fn drop(&mut self) {\n        self.tell();",
        replacement: "    fn drop(&mut self) {",
        integration: &[],
        unit: &[TOLD],
    },
    Mutation {
        name: "progress-build-uncounted",
        package: Package::Core,
        breaks: "an index's build counts none of the rows it reads",
        file: "src/db/fill.rs",
        original: "            parts.watch.give(rows);",
        replacement: "            drop(rows);",
        integration: &[BUILD],
        unit: &[],
    },
    Mutation {
        name: "progress-load-unestimated",
        package: Package::Core,
        breaks: "a load shows no estimate though it holds its rows",
        file: "src/db/write/bulk.rs",
        original: "(u64::try_from(rows.len()).ok(), 1)",
        replacement: "(None, 1)",
        integration: &[LOAD],
        unit: &[],
    },
    Mutation {
        name: "progress-shown-to-all",
        package: Package::Server,
        breaks: "every user sees every connection's progress",
        file: "server/src/shown/progress.rs",
        original: "every || e.user.as_deref().is_some_and(|u| u == seen.auth || seen.manages(u))",
        replacement: "every || e.user.is_some()",
        integration: &[SEEN],
        unit: &[],
    },
    Mutation {
        name: "progress-monitor-blind",
        package: Package::Server,
        breaks: "the database's owner and a holder of MONITOR see only their own progress",
        file: "server/src/shown/progress.rs",
        original: "        let every = seen.may_monitor();",
        replacement: "        let every = seen.may_monitor() && seen.auth.is_empty();",
        integration: &[SEEN],
        unit: &[],
    },
    Mutation {
        name: "progress-unmanaged",
        package: Package::Server,
        breaks: "a holder of USER_ADMIN sees no progress of the users it manages",
        file: "server/src/shown/progress.rs",
        original: "u == seen.auth || seen.manages(u)",
        replacement: "u == seen.auth",
        integration: &["progress::a_holder_of_user_admin_sees_the_progress_of_those_it_manages"],
        unit: &[],
    },
    Mutation {
        name: "member-rows-untold",
        package: Package::Server,
        breaks: "a member tells no rows read with its morsels, so its progress is not known",
        file: "src/exec/parallel/remote/served.rs",
        original: "            counts.push(read.rows());\n",
        replacement: "",
        integration: &[MEMBERS],
        unit: &[],
    },
    Mutation {
        name: "member-source-copied",
        package: Package::Server,
        breaks: "a member gives its part's count to a copy of the scan's watch, so it counts no row",
        file: "src/parts/asked.rs",
        original: "            watch.give(read.clone());",
        replacement: "            watch.clone().give(read.clone());",
        integration: &[MEMBERS],
        unit: &[],
    },
    Mutation {
        name: "morsel-read-uncounted",
        package: Package::Server,
        breaks: "a morsel of a parallel scan adds none of the rows it reads to its scan's count",
        file: "src/exec/parallel/rows.rs",
        original: "let read = crate::exec::progress::told_read(of.split.morsel(at), of.read.as_ref());",
        replacement: "let read = of.split.morsel(at);",
        integration: &[MEMBERS],
        unit: &[],
    },
    Mutation {
        name: "member-untold-as-none",
        package: Package::Core,
        breaks: "a member of an older build that told no count is shown as having read none",
        file: "src/exec/parallel/remote/progressed.rs",
        original: "counts.get(steps).copied());",
        replacement: "Some(counts.get(steps).copied().unwrap_or(0)));",
        integration: &[],
        unit: &["exec::parallel::remote::progressed::tests::a_members_rows_read_ride_its_done_counts_either_way"],
    },
    Mutation {
        name: "member-rows-latest",
        package: Package::Core,
        breaks: "a member's count told out of order falls back",
        file: "src/exec/progress/spread.rs",
        original: "            told.rows = told.rows.max(rows);",
        replacement: "            told.rows = rows;",
        integration: &[],
        unit: &["exec::progress::spread::tests::a_member_count_keeps_the_most_told"],
    },
    Mutation {
        name: "progress-listed-past-its-hold",
        package: Package::Core,
        breaks: "a statement's progress is listed while anything holds its counts, so a statement ended shows a row while a spread part's feeder runs on",
        file: "src/txn/stop/activity.rs",
        original: ".filter_map(Weak::upgrade).filter(|w| !w.ended()).collect();",
        replacement: ".filter_map(Weak::upgrade).collect();",
        integration: &[],
        unit: &[LET_GO],
    },
];
