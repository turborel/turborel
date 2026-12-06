//! The mutations of a statement's lighter lifecycle (RULES.md R-TEST-9,
//! D3710 to D3714) cover a catalog kept as defining no temporary table
//! after it changed, a READ COMMITTED statement that keeps its snapshot
//! though a commit became durable, the end of a transaction that only read
//! refused by a read-only database, a graph created in a transaction left
//! unindexed, the coordinator's hold not seen by a call, commits counted
//! as rollbacks, a transaction made in a retired one left retired or with
//! its last one's undo, a transaction's end never made for its waiters,
//! constraint modes kept past their transaction, a transaction's session
//! told it open past its end (D3860), and a session's original time zone
//! following the database's, its own never parsed, a refused one taking
//! the one before away, or refused with another SQLSTATE than 22009
//! (D3861).

use super::super::{Mutation, Package};

/// The test of the statements of a READ COMMITTED transaction.
const READ_COMMITTED: &str = "statement_path::read_committed_statements_read_each_commit_before_them_14_1";
/// The test of each level's reads.
const LEVELS: &str = "isolation::each_level_reads_what_its_snapshot_holds_4_28";
/// The test of a temporary table created after statements found none.
const TEMPORARY: &str = "statement_path::a_temporary_table_created_after_statements_found_none_is_the_sessions_own_4_9";

/// The test of statements run alone, each a new transaction.
const NEW_EACH: &str = "statement_path::each_statement_alone_is_a_new_transaction_ended_whole_8_2";
/// The test of a transaction's rollback after one that ended.
const OWN_UNDO: &str = "statement_path::a_transaction_after_one_ended_undoes_only_its_own_changes_8_9";

/// The test of a displacement in range set.
const ZONE: &str = "time_zone_set::a_displacement_in_range_is_set_19_4";
/// The test of a displacement refused.
const REFUSED: &str = "time_zone_set::a_displacement_out_of_range_or_null_is_refused_and_changes_nothing_19_4";
/// The test of LOCAL and the original displacement.
const LOCAL: &str = "time_zone_set::local_restores_the_original_displacement_which_never_changes_19_4";

/// The mutations of the statement's lifecycle, in the order they run.
pub const STATEMENT_PATH: [Mutation; 15] = [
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
        file: "src/txn/reading.rs",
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
        original: "self.holding.load(Ordering::Acquire).then(|| *lock_builtin(&self.held)).flatten()",
        replacement: "false.then(|| *lock_builtin(&self.held)).flatten()",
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
    Mutation {
        name: "renewed-left-retired",
        package: Package::Core,
        breaks: "a transaction made in a retired one stays marked retired, so its end is never told to the registries and it stays counted open",
        file: "src/txn/begin.rs",
        original: "(*sync_commit.get_mut(), *open.get_mut(), *depends.get_mut(), *retired) = (true, true, 0, false);",
        replacement: "(*sync_commit.get_mut(), *open.get_mut(), *depends.get_mut(), *retired) = (true, true, 0, true);",
        integration: &[NEW_EACH, OWN_UNDO],
        unit: &[],
    },
    Mutation {
        name: "retired-keeps-undo",
        package: Package::Core,
        breaks: "a retired transaction keeps its undo log, so the next made in it undoes the last one's committed changes as it rolls back [X3.135-1986 §8.9]",
        file: "src/txn/reuse.rs",
        original: "        (*undo, *savepoints) = (UndoLog::default(), Savepoints::default());",
        replacement: "        let _ = undo;\n        *savepoints = Savepoints::default();",
        integration: &[OWN_UNDO],
        unit: &[],
    },
    Mutation {
        name: "ending-never-made",
        package: Package::Core,
        breaks: "a waiter finds no end of an open writer it waits for, as though the writer had ended",
        file: "src/txn/row_waits.rs",
        original: "ends.get_mut(&tx).map(|open| Arc::clone(open.end.get_or_insert_with(Arc::default)))",
        replacement: "ends.get_mut(&tx).and_then(|open| open.end.clone())",
        integration: &[],
        unit: &["txn::row_waits::tests::a_rows_waiters_are_handed_to_its_next_writer"],
    },
    Mutation {
        name: "constraint-modes-kept",
        package: Package::Core,
        breaks: "the constraint modes a transaction set outlast its commit, so the next transaction defers a constraint it never deferred [§14.2 GR1]",
        file: "src/db/integrity/modes.rs",
        original: "        self.all.is_none() && self.named.is_empty() && self.nothing_waits()",
        replacement: "        true",
        integration: &["statement_path::constraint_modes_end_with_the_commit_of_their_transaction_14_2"],
        unit: &[],
    },
    Mutation {
        name: "ended-transaction-still-told",
        package: Package::Core,
        breaks: "a transaction's session goes on naming it open after it ended, as its stop leaves the registry and its activity is never told",
        file: "src/txn/row_waits.rs",
        original: "            stop.activity().ended_transaction(tx);",
        replacement: "            drop(stop);",
        integration: &[],
        unit: &["txn::stop::tests::a_transactions_stop_is_let_go_as_it_ends"],
    },
    Mutation {
        name: "original-zone-follows-database",
        package: Package::Core,
        breaks: "a session's original time zone displacement follows a later change of the database's, though it cannot be changed [ISO/IEC 9075-2:2023 §4.45.2]",
        file: "src/db/clock.rs",
        original: "        if let Some(zone) = self.original.get() {",
        replacement: "        if let Some(zone) = self.original.get().filter(|_| false) {",
        integration: &[LOCAL],
        unit: &[],
    },
    Mutation {
        name: "zone-refused-not-22009",
        package: Package::Core,
        breaks: "SET SESSION.TIME_ZONE refuses a displacement out of range or null with another SQLSTATE than SET TIME ZONE's 22009 [ISO/IEC 9075-2:2023 §19.4 GR1b ii]",
        file: "src/db/session.rs",
        original: "                if zone { refused.with_state(SqlState::INVALID_TIME_ZONE_DISPLACEMENT) } else { refused }",
        replacement: "                refused",
        integration: &[REFUSED],
        unit: &[],
    },
    Mutation {
        name: "own-zone-unparsed",
        package: Package::Core,
        breaks: "a session's own SESSION.TIME_ZONE is never parsed, so its statements are bound with its original displacement, not the one set [ISO/IEC 9075-2:2023 §19.4 GR1b i]",
        file: "src/settings/zone.rs",
        original: "        if key == SESSION_TIME_ZONE {",
        replacement: "        if key != SESSION_TIME_ZONE {",
        integration: &[ZONE],
        unit: &[],
    },
    Mutation {
        name: "refused-setting-drops-own",
        package: Package::Core,
        breaks: "a SET of a session's own setting that is refused takes the value set before away [ISO/IEC 9075-2:2023 §4.41.5]",
        file: "src/settings.rs",
        original: "        let set = value.map(|v| accepted(&definition.name, &definition.kind, v)).transpose()?;\n        self.0.retain(|(k, _)| *k != key);\n",
        replacement: "        self.0.retain(|(k, _)| *k != key);\n        self.zone_set(key);\n        let set = value.map(|v| accepted(&definition.name, &definition.kind, v)).transpose()?;\n",
        integration: &[REFUSED],
        unit: &[],
    },
];
