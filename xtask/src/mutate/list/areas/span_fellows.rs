//! The mutations of a branch's fellows and of what a range shows of its
//! transactions over ranges (RULES.md R-TEST-9, D4250 to D4254). A
//! PREPARE naming no fellows, a prepare record's fellows lost to a crash,
//! a branch that asks no fellow, a refusal that does not hold, a range
//! that remembers nothing ended, a decision kept shown as a branch
//! prepared, the views shown to every user, and an anchor that waits as
//! it may not (D4297), and a branch whose PREPARED is lost noted as one
//! with no link (D4298), and an anchor that asks no range whether it
//! learned a decision kept, or asks once and goes idle (D4299), and a
//! range that answers while it is not open (D4300), and a branch that
//! only read ending with no commit record (D4302), and an outcomes job
//! that waits for a branch before it (D4303), and a branch that lets its
//! locks go before its end is durable (D4304), each broken.

use super::super::{Mutation, Package};

/// The tests of a branch's fellows and the views.
const STATUS: &str = "replicated_state::branches::fellows::a_participant_learns_the_outcome_over_status_after_its_coordinator_dies";
const FELLOW: &str = "replicated_state::branches::fellows::a_branch_whose_anchor_is_lost_learns_from_a_fellow";
const REFUSED: &str = "replicated_state::branches::fellows::a_branch_asked_before_it_prepared_is_refused_and_its_transaction_rolls_back";
const SEEN: &str = "replicated_state::branches::fellows::the_views_show_their_rows_as_the_cluster_views_do";
/// The test of a branch whose PREPARED is lost.
const UNANSWERED: &str = "replicated_state::branches::decided::a_branch_whose_prepared_answer_is_lost_learns_its_decision_from_the_anchor";
/// The test of a decision whose DONE is lost.
const LEARNED: &str = "replicated_state::branches::decided::a_decision_whose_done_is_lost_is_asked_and_forgotten";
/// The unit test of the outcomes job running again.
const AGAIN: &str = "db::rollback::branch::outcome::tests::the_outcomes_job_runs_again_while_a_decision_kept_is_awaited";
/// The unit test of an anchor not open.
const NOT_OPEN: &str = "db::rollback::branch::outcome::tests::an_anchor_not_open_answers_no_rollback";
/// The test of an anchor's wait.
const AHEAD: &str = "replicated_state::branches::prepared::an_anchor_waits_for_no_older_transaction_undecided";
/// The unit test of the outcomes job's commits in the global order.
const IN_ORDER: &str = "db::rollback::branch::outcome::tests::the_outcomes_job_commits_in_the_global_order_and_waits_for_none";
/// The tests of a branch holding its locks until its end is durable.
const ABORT_HELD: &str = "replicated_state::branches::unwritten::a_branch_whose_abort_record_was_refused_keeps_what_it_holds";
const PREPARE_DOUBTED: &str =
    "replicated_state::branches::unwritten::a_branch_whose_prepare_was_answered_in_doubt_stays_prepared_when_rolled_back";
const HANDED_HELD: &str = "replicated_state::branches::handed::refused::a_hand_off_branch_whose_abort_is_refused_stays_prepared";
const COMMIT_HELD: &str = "replicated_state::branches::unwritten::a_branch_committing_keeps_what_it_holds_until_its_record_is_durable";
/// The test of a branch none of whose records reached the log.
const UNLOGGED: &str = "replicated_state::branches::unlogged::a_branch_none_of_whose_records_reached_the_log_ends_at_once_when_rolled_back";
/// The test of a branch that only read.
const READER: &str = "replicated_state::branches::prepared::a_branch_that_only_read_ends_with_a_commit_record";
/// The tests of an anchor whose commit was refused.
const ANCHOR_REFUSED: &str =
    "replicated_state::branches::unwritten::an_anchor_whose_commit_was_refused_ends_rolled_back_on_every_range_once_opened_again";
const ANCHOR_MAY_STAND: &str =
    "replicated_state::branches::unwritten::an_anchor_whose_commit_record_may_stand_tells_no_branch_to_roll_back";
/// The test of a fellow asking an anchor deciding.
const ANCHOR_ASKED: &str = "replicated_state::branches::unwritten::an_anchor_answers_a_fellow_undecided_until_its_commit_record_is_durable";
/// The test of an anchor's prepare met by a promotion.
const ANCHOR_PROMOTED: &str = "db::standby::anchored::a_promotion_ends_an_anchor_prepare_so_no_follower_holds_it_open";
/// The test of a standby being promoted.
const PROMOTING: &str =
    "replicated_state::branches::promoted::a_standby_being_promoted_serves_no_statement_until_its_branches_are_kept_again";

/// Each mechanism taken away, which its tests must then fail.
pub const SPAN_FELLOWS: [Mutation; 25] = [
    Mutation {
        name: "span-fellows-told",
        package: Package::Core,
        breaks: "PREPARE names no fellows, so a branch has none to ask",
        file: "src/txn/spanned/commit.rs",
        original: "Message::Prepare(spanned.ranger.now(), ranges.clone())",
        replacement: "Message::Prepare(spanned.ranger.now(), Vec::new())",
        integration: &[STATUS, FELLOW],
        unit: &[],
    },
    Mutation {
        name: "span-fellows-recovered",
        package: Package::Core,
        breaks: "a branch kept again after a crash forgets the fellows its prepare record names",
        file: "src/db/recovery/branches.rs",
        original: "st.tx.branches.fellows(&branch.name, branch.fellows, true);",
        replacement: "st.tx.branches.fellows(&branch.name, Vec::new(), true);",
        integration: &[FELLOW],
        unit: &[],
    },
    Mutation {
        name: "span-fellows-asked",
        package: Package::Core,
        breaks: "a branch whose anchor cannot be reached asks no fellow",
        file: "src/db/rollback/branch/cooperative.rs",
        original: "let fellows = self.snapshot()?.tx.branches.fellows_of(name);",
        replacement: "let fellows: Vec<u64> = Vec::new();",
        integration: &[FELLOW],
        unit: &[],
    },
    Mutation {
        name: "span-fellows-refusal",
        package: Package::Core,
        breaks: "a branch answered REFUSED still prepares, so its transaction may commit",
        file: "src/txn/branches/fellows.rs",
        original: "            noted.refused = true;",
        replacement: "            noted.refused = false;",
        integration: &[REFUSED],
        unit: &[],
    },
    Mutation {
        name: "span-fellows-remembered",
        package: Package::Core,
        breaks: "a range remembers no transaction ended, so a fellow asking learns nothing",
        file: "src/txn/branches/shown.rs",
        original: "            recent.push_back(ended);",
        replacement: "            drop(ended);",
        integration: &[FELLOW, STATUS],
        unit: &[],
    },
    Mutation {
        name: "span-txns-kept",
        package: Package::Core,
        breaks: "RANGES.TXNS shows a decision kept as a branch prepared",
        file: "src/system/spanned.rs",
        original: "TxnState::Kept => \"C\",",
        replacement: "TxnState::Kept => \"P\",",
        integration: &[STATUS],
        unit: &[],
    },
    Mutation {
        name: "span-txns-seen",
        package: Package::Core,
        breaks: "the views of transactions over ranges show every user their rows",
        file: "src/system/spanned.rs",
        original: "seen.administers_replication() || seen.may_monitor() || seen.operates()",
        replacement: "seen.administers_replication() || seen.may_monitor() || seen.operates() || !seen.auth.is_empty()",
        integration: &[SEEN],
        unit: &[],
    },
    Mutation {
        name: "span-anchor-waits-older",
        package: Package::Core,
        breaks: "an anchor waits for an older transaction undecided, so two anchors may wait for each other",
        file: "src/txn/branches/ahead.rs",
        original: "!decided && age(other) < age(name)",
        replacement: "!decided && age(other) > age(name)",
        integration: &[AHEAD],
        unit: &[],
    },
    Mutation {
        name: "span-unanswered-asks",
        package: Package::Core,
        breaks: "a branch kept prepared whose PREPARED is lost is not noted as one with no link, so it never asks its anchor",
        file: "src/db/rollback/branch/served.rs",
        original: "st.tx.branches.unserve(&open.name);",
        replacement: "drop(&open.name);",
        integration: &[UNANSWERED],
        unit: &[],
    },
    Mutation {
        name: "span-anchor-asks-learned",
        package: Package::Core,
        breaks: "an anchor asks no range whether it learned a decision kept, so one whose DONE was lost is kept for good",
        file: "src/db/rollback/branch/outcome.rs",
        original: "        undecided |= self.ask_learned(&*ranger, &types)?;",
        replacement: "        undecided |= false;",
        integration: &[LEARNED],
        unit: &[AGAIN],
    },
    Mutation {
        name: "span-anchor-asks-again",
        package: Package::Core,
        breaks: "the outcomes job goes idle with a decision kept still awaited, so it is asked no more",
        file: "src/db/rollback/branch/outcome.rs",
        original: "        Ok(!self.snapshot()?.tx.branches.unlearned().is_empty())",
        replacement: "        Ok(self.snapshot()?.tx.branches.unlearned().is_empty() && false)",
        integration: &[],
        unit: &[AGAIN],
    },
    Mutation {
        name: "span-answers-while-open",
        package: Package::Core,
        breaks: "an anchor not open answers from the state it has, so one opened again tells a branch its committed transaction rolled back",
        file: "src/db/rollback/branch/outcome.rs",
        original: "st.tx.held().is_none() && st.tx.stopped_by().is_none()",
        replacement: "st.tx.stopped_by().is_none()",
        integration: &[],
        unit: &[NOT_OPEN],
    },
    Mutation {
        name: "span-outcomes-wait",
        package: Package::Core,
        breaks: "the outcomes job waits for a branch before it in the global order, which only it would ask, so it waits for good",
        file: "src/db/rollback/branch/outcome.rs",
        original: "Committed(global)))) => match self.commit_branch_when(&name, global, false) {",
        replacement: "Committed(global)))) => match self.commit_branch_when(&name, global, true) {",
        integration: &[],
        unit: &[IN_ORDER],
    },
    Mutation {
        name: "span-abort-durable",
        package: Package::Core,
        breaks: "a branch's rollback lets its locks go before its abort record is durable, so a later branch prepares over what the log holds prepared",
        file: "src/txn/branches.rs",
        original: "let ended = self.rollback_logged(&tx, true);",
        replacement: "let ended = self.rollback_logged(&tx, false);",
        integration: &[ABORT_HELD, HANDED_HELD],
        unit: &[],
    },
    Mutation {
        name: "span-rollback-in-doubt-ends",
        package: Package::Core,
        breaks: "a branch whose abort record is not durable is ended all the same, so it is shown rolled back and lets its place go",
        file: "src/txn/branches.rs",
        original: "if !ended.as_ref().err().is_some_and(|e| e.code == Code::InDoubt) {",
        replacement: "if true {",
        integration: &[ABORT_HELD, PREPARE_DOUBTED],
        unit: &[],
    },
    Mutation {
        name: "span-unlogged-branch-held",
        package: Package::Core,
        breaks: "a branch none of whose records reached the log, rolled back on a database taking no change, is held in doubt with its locks though the log holds nothing of it",
        file: "src/txn/end.rs",
        original: "            None if !tx.reached_log() => Ok(()),\n",
        replacement: "",
        integration: &[UNLOGGED],
        unit: &[],
    },
    Mutation {
        name: "span-commit-held",
        package: Package::Core,
        breaks: "a branch's commit lets its locks go before its commit record is durable",
        file: "src/txn/end.rs",
        original: "if !kept {",
        replacement: "if !kept || true {",
        integration: &[COMMIT_HELD],
        unit: &[],
    },
    Mutation {
        name: "span-reader-recorded",
        package: Package::Core,
        breaks: "a branch that only read ends with no commit record, so a range promoted from its log keeps it prepared and rolls it back",
        file: "src/txn/branches.rs",
        original: "let mut recorded = !(tx.wrote() || tx.logged() || anchor);",
        replacement: "let mut recorded = !(tx.wrote() || anchor);",
        integration: &[READER],
        unit: &[],
    },
    Mutation {
        name: "span-anchor-waits-nowait",
        package: Package::Core,
        breaks: "an anchor waits under NOWAIT, so a program on one thread hangs",
        file: "src/txn/branches/ahead.rs",
        original: "let why = if wait == LockWait::NoWait {",
        replacement: "let why = if wait != wait {",
        integration: &[AHEAD],
        unit: &[],
    },
    Mutation {
        name: "span-anchor-abort-durable",
        package: Package::Core,
        breaks: "an anchor whose commit was refused lets its locks go and ends its branch before its abort record is durable",
        file: "src/txn/end.rs",
        original: "self.rollback_logged(tx, prepared)?;",
        replacement: "self.rollback_logged(tx, false)?;",
        integration: &[ANCHOR_REFUSED],
        unit: &[],
    },
    Mutation {
        name: "span-anchor-in-doubt-held",
        package: Package::Core,
        breaks: "an anchor's branch whose abort record is not durable is ended all the same and shown rolled back",
        file: "src/txn/branches.rs",
        original: "|| !anchor || ended.as_ref().is_err_and(|e| e.code == Code::InDoubt))",
        replacement: "|| !anchor)",
        integration: &[ANCHOR_REFUSED],
        unit: &[],
    },
    Mutation {
        name: "span-anchor-commit-may-stand",
        package: Package::Core,
        breaks: "an anchor whose commit record's append was answered in doubt tells every branch to roll back while its record may stand",
        file: "src/txn/end.rs",
        original: "if prepared && e.code == Code::InDoubt {",
        replacement: "if false {",
        integration: &[ANCHOR_MAY_STAND],
        unit: &[],
    },
    Mutation {
        name: "span-promote-opening",
        package: Package::Core,
        breaks: "a standby being promoted serves statements before its branches are kept again, so one may write over what a branch holds",
        file: "src/db/standby.rs",
        original: "self.service_opening();",
        replacement: "",
        integration: &[PROMOTING],
        unit: &[],
    },
    Mutation {
        name: "span-anchor-asked-deciding",
        package: Package::Core,
        breaks: "an anchor deciding answers a fellow committed before its commit record is durable",
        file: "src/txn/branches/fellows.rs",
        original: "Some((_, Some(_), true)) => Message::Decided(Decision::Undecided),",
        replacement: "Some((_, Some(global), true)) => Message::Decided(Decision::Committed(global)),",
        integration: &[ANCHOR_ASKED],
        unit: &[],
    },
    Mutation {
        name: "span-promote-anchor-ended",
        package: Package::Core,
        breaks: "a promotion holds an anchor's prepare as a branch's and gives it no end, so every follower holds it open",
        file: "src/db/standby.rs",
        original: "Change::Prepared { ranges, .. } if ranges.is_empty());",
        replacement: "Change::Prepared { .. });",
        integration: &[],
        unit: &[ANCHOR_PROMOTED],
    },
];
