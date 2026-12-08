//! \[EXTENSION\] The decision of a transaction over ranges reaching a
//! branch whose link was lost, by asking its anchor range under presumed
//! abort (RULES.md D3777). The three ranges are `routed.rs`'s, range 2's
//! writer given a ranger of its own that reaches range 1, the anchor, and
//! running its jobs only when asked, so a test drives its asking. A branch
//! kept prepared whose link was lost before its PREPARED went asks too
//! (RULES.md D4298).

use std::sync::Arc;

use turborel::db::Database;
use turborel::span::Ranger;
use turborel::span::wire::{COMMIT, Message, PREPARED};
use turborel::threads::JobPolicy;
use turborel_test_support::spans::LocalRanges;

use super::routed::{strings, tables, three};
use crate::common::exec;

/// `three`'s ranges, range 2's writer reaching range 1.
fn reaching() -> ([Database; 3], Arc<LocalRanges>) {
    let (dbs, ranges) = three();
    let from_two = LocalRanges::new(2);
    from_two.hold(1, &dbs[0]);
    dbs[1].set_job_policy(JobPolicy::Manual).unwrap();
    dbs[1].set_ranger(Some(from_two as Arc<dyn Ranger>)).unwrap();
    (dbs, ranges)
}

/// Verifies: [EXTENSION] RULES.md D3777. A COMMIT lost on the link to
/// range 2, cut as it is sent, leaves range 2's branch prepared and the
/// transaction committed on ranges 1 and 3. Range 2 asks range 1, which
/// kept the decision, and commits its row too.
#[test]
fn a_commit_lost_on_its_link_is_learned_from_the_anchor() {
    let (dbs, ranges) = reaching();
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO T VALUES (60, 1), (1700, 2), (8000, 3)").unwrap();
    ranges.cut_at(COMMIT);
    s.commit().unwrap();
    for ended in ranges.lose_links() {
        ended.unwrap();
    }
    assert_eq!(dbs[1].prepared_branches().len(), 1, "range 2 heard no decision");
    dbs[1].run_due().unwrap();
    assert_eq!(dbs[1].prepared_branches().len(), 0);
    assert_eq!(tables(&dbs), [strings(&["60,1"]), strings(&["1700,2"]), strings(&["8000,3"])]);
}

/// Verifies: [EXTENSION] RULES.md D3777 (presumed abort). A branch on
/// range 2 prepared by a transaction that never committed, its link then
/// lost, asks range 1, which keeps no decision of it and is not committing
/// it, so it rolls back.
#[test]
fn a_branch_of_a_transaction_never_decided_rolls_back() {
    let (dbs, ranges) = reaching();
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO T VALUES (1800, 4)").unwrap();
    s.ask_branch(2, &Message::Prepare(1, vec![2])).unwrap();
    for ended in ranges.lose_links() {
        ended.unwrap();
    }
    assert_eq!(dbs[1].prepared_branches().len(), 1);
    dbs[1].run_due().unwrap();
    assert_eq!(dbs[1].prepared_branches().len(), 0);
    s.rollback().unwrap();
    assert_eq!(tables(&dbs), [strings(&[]), strings(&[]), strings(&[])]);
}

/// Verifies: [EXTENSION] RULES.md D4298. Range 2's PREPARED is lost on its
/// link, cut as it is sent, after its prepare record stands. The node hears
/// the link lost and rolls its transaction back, so no decision is kept.
/// Range 2's branch, kept prepared with no link, asks range 1 as one whose
/// link was lost after it answered does, and rolls back. Were it not noted
/// as one with no link, it would wait prepared for good, holding its rows.
#[test]
fn a_branch_whose_prepared_answer_is_lost_learns_its_decision_from_the_anchor() {
    let (dbs, ranges) = reaching();
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO T VALUES (60, 1), (1700, 2), (8000, 3)").unwrap();
    ranges.cut_answer_at(PREPARED);
    assert!(s.commit().is_err(), "the node heard range 2's link lost");
    drop(ranges.lose_links());
    assert_eq!(dbs[1].prepared_branches().len(), 1, "range 2 prepared");
    dbs[1].run_due().unwrap();
    assert_eq!(dbs[1].prepared_branches().len(), 0, "range 2 asked its anchor");
    assert_eq!(tables(&dbs), [strings(&[]), strings(&[]), strings(&[])]);
}
