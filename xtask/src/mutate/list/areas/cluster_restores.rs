//! The mutations of a range restored in place (RULES.md R-TEST-9, D3750 to
//! D3754). A time to come taken, a replay that runs past a mark, a point
//! an earlier restore undid taken, an intent passed over by the opening, a
//! compute node that never joins the restored range, sessions kept over
//! it, a change of bounds unseen, changed back or undone, a page node's
//! claim taken without its order, a journal kept over the decision or
//! named by the space put back, the restored range's records let go, and
//! a range shown other than RESTORING while it is restored (D4101), a
//! compute node taking statements as it follows the log before it writes
//! the restored range (D4210), and its join refused as the call's change
//! (D4211), each broken.

use super::super::{Mutation, Package};

/// The test of a range restored as of each kind of point.
const RESTORED: &str = "cluster::tests::restored::a_range_is_restored_in_place_as_of_each_kind_of_point";
/// The test of a restore cut short at each step.
const CUT: &str = "cluster::tests::restored::a_restore_cut_short_is_finished_whole";
/// The test of a restore across a change of bounds.
const BOUNDS: &str = "cluster::tests::restored::a_restore_across_a_change_of_bounds_is_refused";
/// The unit test of a page node's claim by an order.
const ORDERED: &str = "cluster::roles::ordered::tests::a_page_node_claims_a_range_only_by_its_order";
/// The unit test of the changes of rows a restore compares.
const CHANGES: &str = "db::backup::in_place::tests::only_a_committed_difference_is_a_change";
/// The test of a page node showing a restore RESTORING whole.
const SHOWN: &str = "cluster::tests::restored::a_page_node_shows_its_range_restoring_until_it_opens_again";
/// The test of a compute node opened again to write the restored range.
const TO_WRITE: &str = "cluster::tests::restored::a_range_opened_again_to_write_takes_no_statement_until_it_writes";

/// Each mechanism of a restore in place taken away, which its tests must
/// then fail.
pub const CLUSTER_RESTORES: [Mutation; 19] = [
    Mutation {
        name: "restore-time-to-come",
        package: Package::Server,
        breaks: "a restore as of a time to come is taken, restoring the range to its end",
        file: "src/db/backup/in_place.rs",
        original: "RecoveryTarget::Time(t) if *t > st.clock.now() =>",
        replacement: "RecoveryTarget::Time(t) if false && *t > st.clock.now() =>",
        integration: &[],
        unit: &[RESTORED],
    },
    Mutation {
        name: "restore-mark-passed",
        package: Package::Core,
        breaks: "a replay goes on past a restore's mark, taking the restored range's records onto the history undone",
        file: "src/db/standby/marked.rs",
        original: "    marked.is_some_and(|m| at >= m) || restored_branch(bytes).is_some()\n",
        replacement: "    marked.is_some_and(|m| at >= m) || restored_branch(bytes).is_some() && false\n",
        integration: &[],
        unit: &["db::standby::marked::tests::a_replay_stops_before_a_mark_and_past_it"],
    },
    Mutation {
        name: "restore-undone-point-taken",
        package: Package::Server,
        breaks: "a restore point an earlier restore undid is taken, its records read across the mark",
        file: "src/db/backup/copies.rs",
        original: "            return Err(undone(target, q, mark));\n",
        replacement: "            let _ = (q, mark);\n",
        integration: &[],
        unit: &[RESTORED],
    },
    Mutation {
        name: "restore-intent-passed-over",
        package: Package::Server,
        breaks: "an opening finishes no restore decided, so the range opens as it was",
        file: "server/src/cluster/pages/restored.rs",
        original: "versions.restore_intent(&path)? else",
        replacement: "versions.restore_intent(&path)?.filter(|_| false) else",
        integration: &[],
        unit: &[RESTORED, CUT],
    },
    Mutation {
        name: "restore-not-joined",
        package: Package::Server,
        breaks: "the compute node serves on over the history undone, never joining the restored range",
        file: "server/src/cluster/compute/restore.rs",
        original: "} else { self.rejoin() };",
        replacement: "} else { Ok(()) };",
        integration: &[],
        unit: &[RESTORED],
    },
    Mutation {
        name: "restore-sessions-kept",
        package: Package::Server,
        breaks: "a database opened again in place keeps its service, so a session of the history undone goes on",
        file: "src/db/standby/moved.rs",
        original: "        self.end_service(&opening, \"it is opened again over another file system\")?;\n",
        replacement: "",
        integration: &[],
        unit: &[RESTORED],
    },
    Mutation {
        name: "restore-bounds-unseen",
        package: Package::Server,
        breaks: "a restore across a split is taken, the range's bounds put back to before it",
        file: "server/src/cluster/pages/restored.rs",
        original: "db.rows_changed_since(branch, BOUNDS)?",
        replacement: "db.rows_changed_since(branch, \"\")?",
        integration: &[],
        unit: &[BOUNDS],
    },
    Mutation {
        name: "restore-bounds-changed-back",
        package: Package::Core,
        breaks: "a row of BOUNDS changed and changed back is a change, refusing restores the bounds allow",
        file: "src/db/backup/in_place.rs",
        original: "!same(first.as_ref(), now.as_ref())",
        replacement: "true",
        integration: &[],
        unit: &[CHANGES],
    },
    Mutation {
        name: "restore-bounds-statement-undone",
        package: Package::Core,
        breaks: "a statement undone still counts its changes of BOUNDS",
        file: "src/db/backup/in_place.rs",
        original: "held.retain(|(by, ..)| *by < from);",
        replacement: "held.retain(|_| true);",
        integration: &[],
        unit: &[CHANGES],
    },
    Mutation {
        name: "restore-order-unchecked",
        package: Package::Server,
        breaks: "a page node's certificate fences a writer by any order, or none",
        file: "server/src/cluster/roles/ordered.rs",
        original: "if status.epoch > 0 && status.leader.is_empty() && status.nonce == nonce {",
        replacement: "if status.epoch > 0 {",
        integration: &[],
        unit: &[ORDERED],
    },
    Mutation {
        name: "restore-journal-kept",
        package: Package::Core,
        breaks: "a journal outlives the restore's decision, so a crash leaves a space only its journal opens",
        file: "src/disk/store/in_place.rs",
        original: "        space.end_journal(&self.shared)?;\n",
        replacement: "        let _ = &space;\n",
        integration: &["store::journals::a_restore_in_place_ends_the_journal_as_it_is_decided"],
        unit: &[],
    },
    Mutation {
        name: "restore-journal-named",
        package: Package::Core,
        breaks: "the space put back names the journal of the history undone, whose records a claim then replays",
        file: "src/disk/store/in_place.rs",
        original: "        kept,\n        journal: None,\n",
        replacement: "        kept,\n        journal: last.journal.clone(),\n",
        integration: &[],
        unit: &["disk::store::in_place::tests::a_space_is_put_back_to_its_checkpoint"],
    },
    Mutation {
        name: "restore-records-let-go",
        package: Package::Server,
        breaks: "the restored range's checkpoint lets its own records go, so the writer's next commits land below it and are passed over",
        file: "src/db/backup/in_place.rs",
        original: "MemoryLog::whole_after(",
        replacement: "MemoryLog::after(",
        integration: &[],
        unit: &[CUT],
    },
    Mutation {
        name: "restore-state-cut",
        package: Package::Server,
        breaks: "CLUSTER_RANGES's state is too short for RESTORING, so a read of the view fails while a range is restored",
        file: "server/src/cluster/shown.rs",
        original: "const STATE_LENGTH: u32 = 9;",
        replacement: "const STATE_LENGTH: u32 = 8;",
        integration: &[],
        unit: &[SHOWN, CUT],
    },
    Mutation {
        name: "restore-shown-waiting",
        package: Package::Server,
        breaks: "the range taken on again to finish a restore is shown WAITING until it opens",
        file: "server/src/cluster/pages/live.rs",
        original: "fresh.restoring.store(old.is_some(), Ordering::Release);",
        replacement: "fresh.restoring.store(false, Ordering::Release);",
        integration: &[],
        unit: &[SHOWN],
    },
    Mutation {
        name: "restore-shown-after-open",
        package: Package::Server,
        breaks: "a range restored is shown RESTORING still once it is open again",
        file: "server/src/cluster/pages.rs",
        original: "                range.restoring.store(false, Ordering::Release);\n",
        replacement: "",
        integration: &[],
        unit: &[SHOWN],
    },
    Mutation {
        name: "restore-decided-shown-serving",
        package: Package::Server,
        breaks: "a range whose restore is decided is shown SERVING while its intent stands",
        file: "server/src/cluster/pages/restored.rs",
        original: "        if decided.is_err() {\n",
        replacement: "        if true {\n",
        integration: &[],
        unit: &[CUT],
    },
    Mutation {
        name: "restore-joined-following",
        package: Package::Server,
        breaks: "a compute node joining its restored range takes statements once its database follows the log, before it writes",
        file: "server/src/cluster/compute/restore.rs",
        original: "let holds = self.db.reopen_over_to_write(&fs)?;",
        replacement: "let holds = self.db.reopen_over(&fs)?;",
        integration: &[],
        unit: &[TO_WRITE],
    },
    Mutation {
        name: "restore-joined-as-the-call",
        package: Package::Server,
        breaks: "a compute node's join within ALTER RANGE is refused as a change of the service the restore ended, left to its watch",
        file: "src/db/backup/in_place.rs",
        original: "        let _own = Database::unadmitted();\n",
        replacement: "",
        integration: &[],
        unit: &[TO_WRITE],
    },
];
