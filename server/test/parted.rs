//! Replica groups whose links are cut in part, each link through a relay
//! the test closes, between members that run whole, secured by mutual TLS
//! (RULES.md D4182, D4183). A primary no quorum answers falls silent, so a
//! member that reaches a quorum has a view formed and commits, and the old
//! primary serves no read the new view made stale, and joins the new view
//! once its links are made again. A primary a quorum answers keeps its
//! view, and one member cut off alone moves nothing. Each wait only turns
//! a hang into a failure, so whether a test passes never turns on the
//! clock (R-TEST-5).

use std::time::Duration;

use turborel::db::Database;
use turborel::error::Code;
use turborel_test_support::database::rows;

use crate::replication::eventually;
use crate::spread::group::Group;

/// How long a test lets a group run with links cut before it looks that
/// nothing moved, sixty ticks of the group's 50 ms, six view timeouts.
const QUIET: Duration = Duration::from_millis(3_000);

/// The rows of T, read as Y.
const ROWS: &str = "SELECT ID FROM T ORDER BY ID";

/// Makes table T holding row 1 on the primary of `group`, and gives the
/// primary's place and its view.
fn table(group: &Group) -> (usize, u64) {
    group.on_primary(|db| {
        if db.owner().map_err(|e| e.code)?.is_none() {
            Group::user(db, "OWNER")?;
            db.set_owner("OWNER").map_err(|e| e.code)?;
        }
        Group::begun(db)?;
        db.schema("CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (ID INTEGER NOT NULL PRIMARY KEY)").map_err(|e| e.code)?;
        let s = db.session("Y");
        s.run("INSERT INTO T VALUES (1)").map_err(|e| e.code)?;
        s.commit().map_err(|e| e.code)
    });
    let at = group.primary();
    (at, group.nodes[at].serving().unwrap())
}

/// Inserts row `id` into T on `db`, and commits it.
fn insert(db: &Database, id: u32) -> Result<(), Code> {
    let s = db.session("Y");
    s.run(&format!("INSERT INTO T VALUES ({id})")).map_err(|e| e.code)?;
    s.commit().map_err(|e| e.code)
}

/// Whether row `id` is inserted and committed on the member at `at`
/// within the patience, a try refused by a view change tried again.
fn inserted(group: &Group, at: usize, id: u32) -> bool {
    let mut done = false;
    eventually(|| {
        done = done || insert(&group.nodes[at].db, id).is_ok();
        done || rows(&group.nodes[at].db.session("Y"), ROWS).is_ok_and(|r| r.contains(&id.to_string()))
    })
}

/// Whether a read of T on the member at `at` now is refused or holds
/// every row of `committed`, so a member still serving as primary of an
/// old view never gives rows a later view made stale. One already a
/// backup as the read begins may lag, as any backup's reads may.
fn fresh_or_refused(group: &Group, at: usize, committed: &[&str]) -> bool {
    let backup = group.nodes[at].serving().is_none();
    match rows(&group.nodes[at].db.session("Y"), ROWS) {
        Err(_) => true,
        Ok(read) => backup || committed.iter().all(|c| read.contains(&(*c).to_owned())),
    }
}

/// The places of the members of a group of `count` other than `primary`,
/// in order.
fn others(count: usize, primary: usize) -> Vec<usize> {
    (0..count).filter(|&at| at != primary).collect()
}

/// Verifies: [DESIGN] RULES.md D4182, D4183 [VRR §4.2]. A group of four
/// whose primary P reaches only member A, while member C reaches A and
/// member B, the links P and B, P and C, and B and A cut. P's lease lapses
/// and it falls silent, A stops hearing it, and C, which reaches a quorum,
/// serves a later view within the patience and commits a row. Reads on P
/// meanwhile are refused, never giving the rows before that commit. Its
/// links made again, P follows the new view as a backup, refused or fresh
/// at every read until then, and holds each committed row once.
/// Regression test (R-TEST-7). A backup that still heard the old primary
/// kept the group without a primary for the whole partition.
#[test]
fn a_member_reaching_a_quorum_is_served_by_a_new_view() {
    let group = Group::new("parted-four", 4);
    let (p, view) = table(&group);
    let rest = others(4, p);
    let (b, c, a) = (rest[0], rest[1], rest[2]);
    let cut = [(p, b), (p, c), (b, a)];
    for link in cut {
        group.link(link, true);
    }
    let mut new = None;
    let formed = eventually(|| {
        new = rest.iter().copied().find(|&at| group.nodes[at].serving().is_some_and(|v| v > view));
        new.is_some()
    });
    assert!(formed, "a later view serves: {:?}", group.nodes.iter().map(|n| n.kept.of("Replica")).collect::<Vec<_>>());
    let new = new.unwrap();
    assert_eq!(new, c, "the member reaching a quorum serves");
    assert!(inserted(&group, new, 2), "row 2 commits in the new view");
    for read in 0..3 {
        assert!(fresh_or_refused(&group, p, &["1", "2"]), "read {read} on the old primary while parted");
    }
    for link in cut {
        group.link(link, false);
    }
    let rejoined = eventually(|| {
        assert!(fresh_or_refused(&group, p, &["1", "2"]), "a read on the old primary as it rejoins");
        group.nodes[p].serving().is_none() && rows(&group.nodes[p].db.session("Y"), ROWS) == Ok(vec!["1".into(), "2".into()])
    });
    assert!(rejoined, "the old primary follows the new view holding each row once: {:?}", rows(&group.nodes[p].db.session("Y"), ROWS));
    assert_eq!(rows(&group.nodes[new].db.session("Y"), ROWS), Ok(vec!["1".into(), "2".into()]));
    group.stop_all();
}

/// Verifies: [DESIGN] RULES.md D4182 [VRR §4.2]. A ring of five, each
/// member reaching the two beside it. The primary reaches a quorum, so a
/// row commits on it within the patience, and its view stays.
#[test]
fn a_ring_of_five_commits_in_its_view() {
    let group = Group::new("parted-ring", 5);
    let (p, view) = table(&group);
    let ring: Vec<(usize, usize)> = (0..5).flat_map(|a| (a + 2..5).filter(move |&b| !(a == 0 && b == 4)).map(move |b| (a, b))).collect();
    for &link in &ring {
        group.link(link, true);
    }
    std::thread::sleep(QUIET);
    assert!(inserted(&group, p, 2), "row 2 commits in the ring");
    assert_eq!(group.nodes[p].serving(), Some(view), "the primary keeps its view");
    for link in ring {
        group.link(link, false);
    }
    group.stop_all();
}

/// Verifies: [DESIGN] RULES.md D4182, D1620. A backup of four cut off
/// alone for six view timeouts moves nothing. The primary keeps its view
/// and commits, and joined again the member holds the rows in the view it
/// never left.
#[test]
fn a_member_cut_off_alone_moves_nothing() {
    let group = Group::new("parted-alone", 4);
    let (p, view) = table(&group);
    let alone = others(4, p)[1];
    group.cut(alone, true);
    std::thread::sleep(QUIET);
    assert!(inserted(&group, p, 2), "row 2 commits without the member");
    assert_eq!(group.nodes[p].serving(), Some(view), "the primary keeps its view");
    group.cut(alone, false);
    std::thread::sleep(QUIET);
    assert_eq!(group.nodes[p].serving(), Some(view), "the member joined again moves nothing");
    let caught = eventually(|| rows(&group.nodes[alone].db.session("Y"), ROWS) == Ok(vec!["1".into(), "2".into()]));
    assert!(caught, "the member holds the rows");
    group.stop_all();
}

/// Verifies: [DESIGN] RULES.md D4182, D1417. A primary of three that lost
/// its link to one backup, the other still answering it, keeps its view
/// through six view timeouts and commits, and the backup cut from it
/// deposes nothing.
#[test]
fn a_primary_a_quorum_answers_is_not_deposed() {
    let group = Group::new("parted-answered", 3);
    let (p, view) = table(&group);
    let link = (p, others(3, p)[0]);
    group.link(link, true);
    std::thread::sleep(QUIET);
    assert!(inserted(&group, p, 2), "row 2 commits");
    assert_eq!(group.nodes[p].serving(), Some(view), "the primary keeps its view");
    group.link(link, false);
    group.stop_all();
}
