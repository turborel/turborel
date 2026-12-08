//! \[EXTENSION\] What a branch learns of its transaction when its
//! coordinator dies (RULES.md D3777, D4250, D4251), and what a range shows
//! of its transactions over ranges (RULES.md D4252 to D4254). Three ranges
//! hold T as `routed.rs`'s do, range 1 the anchor, each range's database
//! kept in files, so a crash is a database dropped and opened again.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use turborel::catalog::QualifiedName;
use turborel::db::{Database, OpenOptions};
use turborel::error::SqlState;
use turborel::span::wire::{COMMIT, Decision, Message};
use turborel::span::{Bounds, Interval, Ranger, TxnState};
use turborel::threads::JobPolicy;
use turborel::value::types::TypeRegistry;
use turborel_test_support::spans::{Counting, LocalRanges};

use super::routed::{int, strings, tables};
use crate::common::{Scratch, after_crash, exec, rows};

/// The schema of T.
const SCHEMA: &str = "CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)";

fn t() -> QualifiedName {
    QualifiedName { auth: "APP".into(), ident: "T".into() }
}

/// The database of range `range`'s writer, kept under `dir`, as it opens
/// after a crash, owned by APP.
fn opened(dir: &Path, range: u64) -> Database {
    let db = Database::new();
    db.open_files(&after_crash(), &dir.join(range.to_string()), &OpenOptions::default()).unwrap();
    if db.owner().unwrap().is_none() {
        db.create_user("APP", b"x").unwrap();
        db.set_owner("APP").unwrap();
    }
    db
}

/// The three ranges kept under `dir`, range 1's given the ranger, and
/// ranges 2 and 3 each a ranger of their own reaching the other two and
/// running their jobs when asked, as `routed.rs` makes them.
fn three(dir: &Path) -> ([Database; 3], Arc<LocalRanges>, [Arc<LocalRanges>; 2]) {
    let dbs = [opened(dir, 1), opened(dir, 2), opened(dir, 3)];
    let ranges = LocalRanges::new(1);
    ranges.hold(2, &dbs[1]);
    ranges.hold(3, &dbs[2]);
    dbs[0].set_ranger(Some(Arc::<LocalRanges>::clone(&ranges) as Arc<dyn Ranger>)).unwrap();
    dbs[0].schema(SCHEMA).unwrap();
    let tag = dbs[0].span_tag(&t()).unwrap().unwrap();
    for db in &dbs[1..] {
        db.session("APP").set_span_tags(vec![(t(), tag)]).unwrap();
        db.schema(SCHEMA).unwrap();
    }
    let key = |k| dbs[0].span_key(&t(), &[int(k)]).unwrap();
    let (low, high) = (key(1000), key(5000));
    dbs[0].set_span_bounds(Bounds::serving(1, Interval { low: Vec::new(), high: Some(low.clone()) }, (0, 2))).unwrap();
    dbs[1].set_span_bounds(Bounds::serving(2, Interval { low, high: Some(high.clone()) }, (1, 3))).unwrap();
    dbs[2].set_span_bounds(Bounds::serving(3, Interval { low: high, high: None }, (2, 0))).unwrap();
    let others = [reaching(&dbs, 2), reaching(&dbs, 3)];
    (dbs, ranges, others)
}

/// Range `own`'s ranger, reaching every other range of `dbs`, the
/// database of `own` running its jobs only when asked.
fn reaching(dbs: &[Database; 3], own: u64) -> Arc<LocalRanges> {
    let ranger = LocalRanges::new(own);
    for (range, db) in (1..).zip(dbs) {
        if range != own {
            ranger.hold(range, db);
        }
    }
    let db = &dbs[usize::try_from(own - 1).unwrap()];
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_ranger(Some(Arc::<LocalRanges>::clone(&ranger) as Arc<dyn Ranger>)).unwrap();
    ranger
}

/// A scratch directory and its path.
fn scratch(name: &str) -> (Scratch, PathBuf) {
    let scratch = Scratch::new(name);
    let dir = scratch.path("ranges");
    (scratch, dir)
}

/// Commits a row on each range from range 1, its COMMIT to range 2 lost
/// on its link, then loses every link, as the coordinator's node dying
/// does. Range 2's branch is left prepared, and ranges 1 and 3 committed.
fn committed_but_range_two(dbs: &[Database; 3], ranges: &LocalRanges) {
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO T VALUES (60, 1), (1700, 2), (8000, 3)").unwrap();
    ranges.cut_at(COMMIT);
    s.commit().unwrap();
    for ended in ranges.lose_links() {
        ended.unwrap();
    }
    assert_eq!(dbs[1].prepared_branches().len(), 1, "range 2 heard no decision");
}

/// How each transaction range `db` shows stands: its role, state and
/// ranges, as CLUSTER_TRANSACTIONS shows them.
fn standing(db: &Database, auth: &str) -> Vec<String> {
    let query = "SELECT ANCHOR_RANGE, TRIM(ROLE), TRIM(STATE), TRIM(PARTICIPANTS), TRIM(AWAITING), \
                 PREPARE_TIME IS NOT NULL, GLOBAL_TIMESTAMP IS NOT NULL, DECIDED_AT IS NOT NULL \
                 FROM INFORMATION_SCHEMA.CLUSTER_TRANSACTIONS ORDER BY TRANSACTION_ID";
    rows(&db.session(auth), query).unwrap()
}

/// RANGES.TXNS of range `db`, as APP reads it.
fn records(db: &Database) -> Vec<String> {
    rows(&db.session("APP"), "SELECT STATUS, G IS NOT NULL, TRIM(PARTICIPANTS) FROM RANGES.TXNS").unwrap()
}

/// Verifies: [EXTENSION] RULES.md D3777, D4252. A COMMIT lost on its link
/// to range 2, then the coordinator's node dying, leaves range 2's branch
/// prepared. The anchor's database crashes too and opens again, as a new
/// writer of range 1 would, keeping the decision again from its log. Range
/// 2 asks it STATUS over the outcome kind, learns the transaction
/// committed, and commits its row. CLUSTER_TRANSACTIONS shows the
/// decision kept on the anchor while range 2 had not learned it, and the
/// branch committed after.
#[test]
fn a_participant_learns_the_outcome_over_status_after_its_coordinator_dies() {
    let (_scratch, dir) = scratch("fellows-status");
    let (dbs, ranges, [from_two, _]) = three(&dir);
    committed_but_range_two(&dbs, &ranges);
    let [anchor, two, three] = dbs;
    drop(anchor);
    let anchor = opened(&dir, 1);
    from_two.release(1);
    from_two.hold(1, &anchor);
    anchor.set_ranger(Some(Arc::new(Counting::new(1)) as Arc<dyn Ranger>)).unwrap();
    // Replay keeps the decision for both other ranges, as which learned it
    // is not logged.
    assert_eq!(standing(&anchor, "APP"), ["1,ANCHOR,COMMITTED,1,2,3,2,3,FALSE,TRUE,TRUE"]);
    assert_eq!(records(&anchor), ["C,TRUE,1,2,3"]);
    assert_eq!(standing(&two, "APP"), ["1,BRANCH,PREPARED,1,2,3,NULL,TRUE,FALSE,FALSE"]);
    assert_eq!(records(&two), ["P,FALSE,1,2,3"]);
    two.run_due().unwrap();
    assert_eq!(two.prepared_branches().len(), 0);
    assert_eq!(tables(&[anchor.clone(), two.clone(), three]), [strings(&["60,1"]), strings(&["1700,2"]), strings(&["8000,3"])]);
    assert_eq!(standing(&two, "APP"), ["1,BRANCH,COMMITTED,1,2,3,NULL,TRUE,TRUE,TRUE"]);
    assert!(records(&two).is_empty(), "nothing kept once committed");
    // A decision kept again knows the ranges yet to learn it alone. The
    // anchor's thread serving range 2 notes its DONE after range 2 returns.
    let yet = ["1,ANCHOR,COMMITTED,1,3,3,FALSE,TRUE,TRUE"];
    for _ in 0..3000 {
        if standing(&anchor, "APP") == yet {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(standing(&anchor, "APP"), yet, "range 3 yet to ask");
}

/// Verifies: [EXTENSION] RULES.md D4250, D4251. Range 2's branch is left
/// prepared as above, and range 2's database crashes and opens again,
/// keeping its branch again with the fellows its prepare record named. The
/// anchor cannot be reached, so range 2 asks its fellow, range 3, which
/// committed and remembers it, and learns the transaction committed.
#[test]
fn a_branch_whose_anchor_is_lost_learns_from_a_fellow() {
    let (_scratch, dir) = scratch("fellows-ask");
    let (dbs, ranges, [from_two, _]) = three(&dir);
    committed_but_range_two(&dbs, &ranges);
    let [anchor, two, three] = dbs;
    drop(two);
    let two = opened(&dir, 2);
    two.set_job_policy(JobPolicy::Manual).unwrap();
    from_two.release(1);
    two.set_ranger(Some(Arc::<LocalRanges>::clone(&from_two) as Arc<dyn Ranger>)).unwrap();
    assert_eq!(standing(&two, "APP"), ["1,BRANCH,PREPARED,1,2,3,NULL,TRUE,FALSE,FALSE"], "kept again with its fellows");
    two.run_due().unwrap();
    assert!(two.prepared_branches().is_empty(), "learned from range 3");
    assert_eq!(tables(&[anchor, two, three]), [strings(&["60,1"]), strings(&["1700,2"]), strings(&["8000,3"])]);
}

/// Verifies: [EXTENSION] RULES.md D4251 (cooperative termination). With
/// the anchor lost and its one fellow prepared too, a branch learns
/// nothing and stays prepared, as two-phase commit must block; asked of a
/// transaction it knows nothing of, a range answers not yet decided.
#[test]
fn fellows_all_prepared_tell_nothing() {
    let (_scratch, dir) = scratch("fellows-blocked");
    let (dbs, ranges, [from_two, from_three]) = three(&dir);
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO T VALUES (1700, 2), (8000, 3)").unwrap();
    s.ask_branch(2, &Message::Prepare(1, vec![2, 3])).unwrap();
    s.ask_branch(3, &Message::Prepare(1, vec![2, 3])).unwrap();
    for ended in ranges.lose_links() {
        ended.unwrap();
    }
    from_two.release(1);
    from_three.release(1);
    dbs[1].run_due().unwrap();
    assert_eq!(dbs[1].prepared_branches().len(), 1, "range 3 is prepared too, so nothing is learned");
    assert!(matches!(asked(&from_two, 3, b"unknown"), Message::Decided(Decision::Undecided)));
    // The anchor reached again answers, and both roll back.
    from_two.hold(1, &dbs[0]);
    from_three.hold(1, &dbs[0]);
    s.rollback().unwrap();
    settled(&dbs[1], &from_two);
    settled(&dbs[2], &from_three);
}

/// Asks `db`, given `ranger`, to ask its branches' decisions and runs its
/// jobs, until it keeps no branch prepared, within 30 seconds. A round
/// that learns nothing asks for no other while its jobs run when asked.
fn settled(db: &Database, ranger: &Arc<LocalRanges>) {
    for _ in 0..3000 {
        db.set_ranger(Some(Arc::<LocalRanges>::clone(ranger) as Arc<dyn Ranger>)).unwrap();
        db.run_due().unwrap();
        if db.prepared_branches().is_empty() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("a branch is still prepared");
}

/// What range `range`'s writer answers `ranger`'s asking PREPARED? of the
/// transaction `name`.
fn asked(ranger: &LocalRanges, range: u64, name: &[u8]) -> Message {
    let link = ranger.open(range).unwrap();
    link.send(Message::AskPrepared(name.to_vec(), ranger.own()).encode()).unwrap();
    let bytes = link.recv(Duration::from_secs(30)).unwrap().expect("an answer");
    Message::decode(&bytes, &TypeRegistry::default()).unwrap()
}

/// Verifies: [EXTENSION] RULES.md D4251, D4253. A fellow asking PREPARED?
/// of a branch open on range 3 and not prepared is answered REFUSED, and
/// RANGES.TXNS shows the refusal. The branch's PREPARE then fails with
/// SQLSTATE 40001, so the transaction rolls back on every range, and
/// CLUSTER_TRANSACTIONS shows it rolled back.
#[test]
fn a_branch_asked_before_it_prepared_is_refused_and_its_transaction_rolls_back() {
    let (_scratch, dir) = scratch("fellows-refused");
    let (dbs, _ranges, [from_two, _]) = three(&dir);
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO T VALUES (60, 1), (1700, 2), (8000, 3)").unwrap();
    let shown = dbs[2].transactions_over_ranges();
    assert_eq!(shown.iter().map(|t| t.state).collect::<Vec<_>>(), [TxnState::Active]);
    let name = shown[0].name.clone();
    assert!(matches!(asked(&from_two, 3, &name), Message::Refused));
    assert_eq!(records(&dbs[2]), ["R,FALSE,1"]);
    assert!(matches!(asked(&from_two, 3, &name), Message::Refused), "refused again");
    let refused = s.commit().unwrap_err();
    assert_eq!(refused.state, Some(SqlState::SERIALIZATION_FAILURE), "{refused}");
    assert_eq!(tables(&dbs), [strings(&[]), strings(&[]), strings(&[])]);
    assert_eq!(standing(&dbs[2], "APP"), ["1,BRANCH,ROLLED BACK,1,2,3,NULL,FALSE,FALSE,FALSE"]);
    assert!(matches!(asked(&from_two, 3, &name), Message::Decided(Decision::Aborted)), "remembered rolled back");
}

/// Verifies: [EXTENSION] RULES.md D4253, D4254. The views show their rows
/// to the owner and a user granted MONITOR, as the cluster's views do, and
/// none to another user. Neither can be written. The grant runs on every
/// range before the transaction left prepared on range 2, as a commit
/// there after it would wait for its decision (RULES.md D3777).
#[test]
fn the_views_show_their_rows_as_the_cluster_views_do() {
    let (_scratch, dir) = scratch("fellows-seen");
    let (dbs, ranges, _) = three(&dir);
    for db in &dbs {
        for user in ["WATCHER", "STRANGER"] {
            db.create_user(user, b"x").unwrap();
        }
    }
    let app = dbs[1].session("APP");
    exec(&app, "GRANT MONITOR TO WATCHER").unwrap();
    app.commit().unwrap();
    committed_but_range_two(&dbs, &ranges);
    let watched = standing(&dbs[1], "WATCHER");
    assert_ne!(watched, [] as [String; 0]);
    assert_eq!(watched, standing(&dbs[1], "APP"), "a monitor sees what the owner sees");
    assert_eq!(standing(&dbs[1], "STRANGER"), [] as [String; 0]);
    assert_eq!(rows(&dbs[1].session("STRANGER"), "SELECT * FROM RANGES.TXNS").unwrap(), [] as [String; 0]);
    assert!(exec(&app, "DELETE FROM RANGES.TXNS").is_err(), "a system table is not written");
    assert!(exec(&app, "INSERT INTO INFORMATION_SCHEMA.CLUSTER_TRANSACTIONS (ANCHOR_RANGE) VALUES (1)").is_err());
}
