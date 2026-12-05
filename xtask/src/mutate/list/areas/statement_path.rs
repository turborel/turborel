//! The mutations of a statement's lighter lifecycle (RULES.md R-TEST-9,
//! D3710 to D3713) cover a catalog kept as defining no temporary table
//! after it changed, a READ COMMITTED statement that keeps its snapshot
//! though a commit became durable, the end of a transaction that only read
//! refused by a read-only database, a graph created in a transaction left
//! unindexed, the coordinator's hold not seen by a call, and commits
//! counted as rollbacks.

use super::super::{Mutation, Package};

/// The test of the statements of a READ COMMITTED transaction.
const READ_COMMITTED: &str = "statement_path::read_committed_statements_read_each_commit_before_them_14_1";
/// The test of each level's reads.
const LEVELS: &str = "isolation::each_level_reads_what_its_snapshot_holds_4_28";
/// The test of a temporary table created after statements found none.
const TEMPORARY: &str = "statement_path::a_temporary_table_created_after_statements_found_none_is_the_sessions_own_4_9";

/// The mutations of the statement's lifecycle, in the order they run.
pub const STATEMENT_PATH: [Mutation; 6] = [
    Mutation {
        name: "temporaries-kept-stale",
        package: Package::Core,
        breaks: "a session that found no temporary table in one catalog finds none in any later one, so a temporary table created since has no instance of its own [§4.9]",
        file: "src/db/temporary.rs",
        original: "        let seen = plain.as_ref().is_some_and(|p| std::ptr::addr_eq(p.as_ptr(), Arc::as_ptr(&st.catalog)));",
        replacement: "        let seen = plain.is_some();",
        integration: &[TEMPORARY],
        unit: &[],
    },
    Mutation {
        name: "read-committed-never-renewed",
        package: Package::Core,
        breaks: "a READ COMMITTED statement keeps its transaction's first snapshot, so it misses a commit made durable before it began [§14.1 GR5]",
        file: "src/txn.rs",
        original: "        let moved = || self.origin.shared.clock.durable() != self.snapshot();",
        replacement: "        let moved = || false;",
        integration: &[READ_COMMITTED, LEVELS],
        unit: &[],
    },
    Mutation {
        name: "read-only-commit-refused",
        package: Package::Core,
        breaks: "a read-only database refuses the commit of a transaction that logged nothing",
        file: "src/db/admission.rs",
        original: "        if tx.logged() && self.is_read_only() {",
        replacement: "        if self.is_read_only() {",
        integration: &["read_only_database::a_read_only_database_refuses_changes_and_runs_its_maintenance"],
        unit: &[],
    },
    Mutation {
        name: "created-graph-unindexed",
        package: Package::Core,
        breaks: "an ENFORCED graph a transaction created is given no adjacency index as the transaction commits [GS §13.2]",
        file: "src/db/graphs/adjacency.rs",
        original: "        let created: Vec<QualifiedName> = if self.inner.borrow().staged.is_some() {",
        replacement: "        let created: Vec<QualifiedName> = if false {",
        integration: &["graph_table::adjacency::enforced_graphs_are_indexed_13_2"],
        unit: &[],
    },
    Mutation {
        name: "hold-unseen",
        package: Package::Core,
        breaks: "a call of a session whose database is retired is served, as the coordinator's hold is never read",
        file: "src/txn/logging.rs",
        original: "        if !self.holding.load(Ordering::Acquire) {\n            return None;",
        replacement: "        if true {\n            return None;",
        integration: &[],
        unit: &["db::rollback::tests::a_session_dropped_of_a_database_retired_ends_its_transaction"],
    },
    Mutation {
        name: "commits-counted-rolled-back",
        package: Package::Server,
        breaks: "a database counts its commits as rollbacks and its rollbacks as commits",
        file: "src/db/database/ended.rs",
        original: "        let added = if committed { [1, 0] } else { [0, 1] };",
        replacement: "        let added = if committed { [0, 1] } else { [1, 0] };",
        integration: &["shown::a_server_counts_the_transactions_ended"],
        unit: &[],
    },
];
