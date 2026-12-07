//! The mutations of keys handed between ranges (RULES.md R-TEST-9, D3789
//! to D3793, D4190). A bounds lock closed over its holders, a row changed
//! during the copy missed, the moved rows kept at the source, a range
//! merged away whose neighbour still names it, BOUND taken over bounds
//! held, a restore taken across a record of bounds, a branch over ranges
//! prepared as the log is read on passed over, a commit not yet durable
//! as the rows are read passed over, and an anchor that only read left
//! prepared once it commits (D4296), each broken.

use super::super::{Mutation, Package};

/// The test of splits, moves and merges over ranges of one process.
const HANDED: &str = "replicated_state::branches::handed::splits_moves_and_merges_hand_rows_over";
/// The test of hand-offs the chain refuses.
const REFUSED: &str = "replicated_state::branches::handed::a_hand_off_that_breaks_the_chain_is_refused";
/// The test of transfers running while keys are handed off.
const TRANSFERS: &str = "replicated_state::branches::handed::transfers_go_on_while_keys_are_handed_off";
/// The unit test of a close that runs out.
const RUNS_OUT: &str = "span::gate::tests::a_close_that_runs_out_leaves_it_open";
/// The server's test of keys handed between writers over links.
const WRITERS: &str = "cluster::tests::handed::keys_are_handed_between_writers_while_transfers_run";
/// The test of an anchor that read and wrote nothing, committed.
const ANCHOR: &str = "replicated_state::branches::prepared::an_anchor_that_only_read_holds_nothing_once_it_commits";
/// The test of rows a transaction over ranges wrote, handed to its anchor.
const TO_ANCHOR: &str = "replicated_state::branches::handed::rows_a_transaction_over_ranges_wrote_are_handed_to_its_anchor";
/// The unit test of bounds logged past a point.
const LOGGED: &str = "db::backup::in_place::tests::bounds_logged_past_a_point_are_a_change";

/// Each mechanism of a hand-off taken away, which its tests must then
/// fail.
pub const HANDED_KEYS: [Mutation; 9] = [
    Mutation {
        name: "handoff-lock-over-holders",
        package: Package::Core,
        breaks: "a bounds lock closes while transactions still hold it, so a key may be served by two ranges",
        file: "src/span/gate.rs",
        original: "        if self.holders.load(Ordering::Acquire) > 0 || !idle() {\n",
        replacement: "        if false {\n",
        integration: &[],
        unit: &[RUNS_OUT],
    },
    Mutation {
        name: "handoff-tail-missed",
        package: Package::Core,
        breaks: "a row changed during the copy is not sent again, so the target keeps it as it was copied",
        file: "src/db/rollback/branch/handing/moved.rs",
        original: "        if moving.keys.holds(&key) {\n",
        replacement: "        if false && moving.keys.holds(&key) {\n",
        integration: &[TRANSFERS],
        unit: &[],
    },
    Mutation {
        name: "handoff-rows-kept",
        package: Package::Core,
        breaks: "the source keeps the rows it handed off, so a range holds rows of keys it no longer holds",
        file: "src/db/rollback/branch/handing.rs",
        original: "let cut = mover.trim_handed(&moving.keys).map(drop).and_then(|()| mover.commit());",
        replacement: "let cut = mover.commit();",
        integration: &[HANDED],
        unit: &[],
    },
    Mutation {
        name: "handoff-unrelinked",
        package: Package::Core,
        breaks: "the range next to a split or merge still names the range it named, so the chain of ranges breaks",
        file: "src/db/rollback/branch/handing.rs",
        original: "        relink(ranger, &st.types, &plan.relinks)\n",
        replacement: "        relink(ranger, &st.types, &[])\n",
        integration: &[HANDED],
        unit: &[],
    },
    Mutation {
        name: "handoff-bound-over-bounds",
        package: Package::Core,
        breaks: "BOUND of a range holding bounds does nothing rather than being refused",
        file: "src/db/rollback/branch/handing/statements.rs",
        original: "            Some(held) if held == every => Ok(()),\n",
        replacement: "            Some(_held) if true => Ok(()),\n",
        integration: &[REFUSED],
        unit: &[],
    },
    Mutation {
        name: "handoff-restore-across-bounds",
        package: Package::Core,
        breaks: "a record of a range's bounds past a point is not seen, so a restore across a hand-off is taken",
        file: "src/db/backup/in_place.rs",
        original: "            if at > after && matches!(",
        replacement: "            if false && at > after && matches!(",
        integration: &[],
        unit: &[LOGGED],
    },
    Mutation {
        name: "handoff-prepared-passed",
        package: Package::Server,
        breaks: "the log is read on from past a branch prepared as the copy began, so its change, committed after, never reaches the target",
        file: "src/db/rollback/branch/handing/moved.rs",
        original: "    let next = st.tx.branches.listed().is_empty().then(||",
        replacement: "    let next = true.then(||",
        integration: &[],
        unit: &[WRITERS],
    },
    Mutation {
        name: "handoff-commit-unsynced",
        package: Package::Server,
        breaks: "the rows are read before each commit already logged is durable, so a change logged before the place noted is never seen",
        file: "src/db/rollback/branch/handing/moved.rs",
        original: "    st.tx.wait_durable(latest)?;\n",
        replacement: "    drop(latest);\n",
        integration: &[],
        unit: &[WRITERS],
    },
    Mutation {
        name: "handoff-anchor-read-held",
        package: Package::Core,
        breaks: "an anchor that read and wrote nothing stays prepared once it commits, refusing every later writer of what it read, a hand-off's among them",
        file: "src/engine/rows/mvcc/stamps.rs",
        original: "        if prepared {\n            self.read_prepared(tx, at);\n        }\n",
        replacement: "        let _ = prepared;\n",
        integration: &[ANCHOR, TO_ANCHOR],
        unit: &[],
    },
];
