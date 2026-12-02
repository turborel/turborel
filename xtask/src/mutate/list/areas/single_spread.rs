//! The mutations of a part of a node of one thread spread over its
//! replica group (RULES.md R-TEST-9, D1511, D1518). Such a node walks its
//! plan for parts only if members may take them, makes a part of one
//! thread only where it has one thread and the part reads the rows a part
//! reads, and spreads it over the members its count finds worth it. Each
//! member is counted by the threads it gives, the setting's or else those
//! it stated, a stated 0 as none, and members are taken in order while
//! their threads fit (RULES.md D1518).

use super::super::{Mutation, Package};

/// The test of a part of a node of one thread spread and read alone.
const SINGLE: &str = "spread::single::a_node_of_one_thread_spreads_its_parts_over_its_members";
/// The test of the threads a member gives.
const THREADS: &str = "parts::asked::tests::a_member_gives_the_threads_set_else_stated_else_those_here";
/// The test of members taken while their threads fit.
const TAKEN: &str = "physical::parallel::spread::tests::members_are_taken_in_order_while_their_threads_fit";
/// The test of a part counting the threads its members stated.
const STATED: &str = "physical::parallel::spread::tests::a_part_counts_each_member_by_the_threads_it_stated";
/// The test of each condition of the choice.
const CHOICE: &str = "physical::parallel::single::tests::a_node_of_one_thread_spreads_a_part_only_its_members_pay_for";

/// Each mechanism of a part of one thread taken away, which its test must
/// then fail.
pub const SINGLE_SPREAD: [Mutation; 8] = [
    Mutation {
        name: "single-not-walked",
        package: Package::Server,
        breaks: "a node of one thread never walks its plan for parts, so none spreads",
        file: "src/physical/parallel.rs",
        original: "    if asked.most > 1 || spread::offered(db) {",
        replacement: "    if asked.most > 1 {",
        integration: &[SINGLE],
        unit: &[],
    },
    Mutation {
        name: "single-members-dropped",
        package: Package::Server,
        breaks: "a part of one thread is marked but spread over no member, so its one thread reads it all",
        file: "src/physical/parallel.rs",
        original: "    let spread = if single > 0 { single } else { rooted.map_or(0, |rows| spread::members(asked.db, &input, (rows, degree))) };",
        replacement: "    let spread = if single > 0 { 0 } else { rooted.map_or(0, |rows| spread::members(asked.db, &input, (rows, degree))) };",
        integration: &[SINGLE],
        unit: &[],
    },
    Mutation {
        name: "single-of-many-threads",
        package: Package::Core,
        breaks: "a node of two threads counts its members as one of one thread, beside its own degree",
        file: "src/physical/parallel/single.rs",
        original: "        if self.most > 1 || rows < self.least {",
        replacement: "        if rows < self.least {",
        integration: &[],
        unit: &[CHOICE],
    },
    Mutation {
        name: "single-few-rows",
        package: Package::Core,
        breaks: "a part of one thread reading fewer rows than a part reads is still made one",
        file: "src/physical/parallel/single.rs",
        original: "        if self.most > 1 || rows < self.least {",
        replacement: "        if self.most > 1 {",
        integration: &[],
        unit: &[CHOICE],
    },
    Mutation {
        name: "stated-threads-ignored",
        package: Package::Core,
        breaks: "a member is asked for the threads here whatever it stated",
        file: "src/parts/asked.rs",
        original: "    stated.filter(|&n| n > 0).map_or(degree, |n| usize::try_from(n).unwrap_or(usize::MAX)).max(1)",
        replacement: "    stated.filter(|_| false).map_or(degree, |n| usize::try_from(n).unwrap_or(usize::MAX)).max(1)",
        integration: &[],
        unit: &[THREADS],
    },
    Mutation {
        name: "stated-zero-counted",
        package: Package::Core,
        breaks: "a member stating 0 threads is counted as giving one, not as stating none",
        file: "src/parts/asked.rs",
        original: "    stated.filter(|&n| n > 0).map_or(degree, |n| usize::try_from(n).unwrap_or(usize::MAX)).max(1)",
        replacement: "    stated.map_or(degree, |n| usize::try_from(n).unwrap_or(usize::MAX)).max(1)",
        integration: &[],
        unit: &[THREADS],
    },
    Mutation {
        name: "taken-past-the-room",
        package: Package::Core,
        breaks: "a member whose threads no longer fit is taken all the same",
        file: "src/physical/parallel/spread.rs",
        original: "        if w > left {",
        replacement: "        if w > left.saturating_add(w) {",
        integration: &[],
        unit: &[TAKEN],
    },
    Mutation {
        name: "stated-unplanned",
        package: Package::Core,
        breaks: "the planner counts every member as the threads here, whatever it stated",
        file: "src/physical/parallel/spread.rs",
        original: "    let stated: Vec<usize> = linked.iter().take(asked).map(|m| threads(set, m.threads, degree)).collect();",
        replacement: "    let stated: Vec<usize> = linked.iter().take(asked).map(|_| threads(set, None, degree)).collect();",
        integration: &[],
        unit: &[STATED],
    },
];
