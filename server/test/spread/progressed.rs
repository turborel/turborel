//! The progress of a part spread over the members of its replica group
//! (RULES.md D2645). Each member tells the rows it read with each morsel
//! it gives, and the node reading the part shows them beside its own.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use super::group::Group;
use super::{ROWS, made, reader, spread};
use crate::replication::eventually;

/// Verifies: [EXTENSION] RULES.md D2645. A grouping's part spread over
/// the two other members of its group shows, at the end of each batch
/// read here and as each member tells, rows done by each member that ran
/// morsels of it, under the scan's node, beside the node's own. Every
/// member's count is known and some member tells rows it read, which a
/// count given to a copy of the scan's watch never does. Each member's
/// rows never fall, at most two members count, and at the last count
/// seen the scan's own rows and its members' are every row of the table,
/// so a morsel dropped or counted twice fails. The statement ended leaves
/// no progress.
///
/// Verifies: [EXTENSION] RULES.md D3575. Each member's row shows the time
/// and bytes its feed took in, which never fall.
#[test]
fn a_spread_part_shows_each_members_rows() {
    let group = Group::new("spread-progress", 3);
    made(&group);
    let db = &group.nodes[group.primary()].db;
    let s = reader(db, "Y", 2);
    let sql = "SELECT G, COUNT(*), SUM(V) FROM R WHERE V < 900 GROUP BY G ORDER BY G";
    assert!(eventually(|| spread(&s, sql)), "spreads");
    drop(s.rollback());
    let stop = s.canceller();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&seen);
    db.pace_progress(Some(Arc::new(move || kept.lock().unwrap().push(stop.activity().progress())))).unwrap();
    let read = turborel_test_support::database::rows(&s, sql);
    db.pace_progress(None).unwrap();
    assert_eq!(read.map(|r| r.len()), Ok(11), "a row a group");
    drop(s.rollback());
    assert_eq!(s.canceller().activity().progress(), [], "ended");
    let seen = seen.lock().unwrap().clone();
    let told: Vec<_> = seen.iter().flatten().filter(|p| p.member.is_some()).collect();
    assert!(!told.is_empty(), "members told: {seen:?}");
    // A member's first morsels may hold no row its scan keeps, so it tells
    // none read, truly, until one does. Every count is known, and some
    // member tells rows it read.
    assert!(told.iter().all(|p| p.kind == "SeqScan" && p.rows.is_some()), "{told:?}");
    assert!(told.iter().any(|p| p.rows.is_some_and(|r| r > 0)), "members read rows: {told:?}");
    let members: BTreeSet<_> = told.iter().filter_map(|p| p.member).collect();
    assert!(members.len() <= 2, "{members:?}");
    for member in members {
        let rows: Vec<_> = told.iter().filter(|p| p.member == Some(member)).map(|p| p.rows).collect();
        assert!(rows.windows(2).all(|w| w[0] <= w[1]), "member {member}: {rows:?}");
    }
    // The pace runs under the lock that keeps what it sees, after each
    // batch's rows and each member's telling, so the last it saw follows
    // every count. A member's last morsel ends after all its others, so
    // the most it told is all it read. The scan's own rows and its
    // members' then are every row of R, none dropped or read twice.
    let last = seen.last().map(Vec::as_slice).unwrap_or_default();
    let node = told.first().map(|p| p.node);
    let scanned: Vec<_> = last.iter().filter(|p| Some(p.node) == node).map(|p| (p.member, p.rows)).collect();
    let sum: u64 = scanned.iter().filter_map(|(_, rows)| *rows).sum();
    assert_eq!(usize::try_from(sum), Ok(ROWS), "{scanned:?}");
    // [EXTENSION] RULES.md D3575. Each member's row shows the time and the
    // bytes its feed took in, more than none once it gave a morsel, and
    // neither falls. The node's own rows show neither.
    assert!(seen.iter().flatten().filter(|p| p.member.is_none()).all(|p| p.moved.is_none()), "own rows move nothing");
    assert!(told.iter().all(|p| p.moved.is_some_and(|(_, bytes)| bytes > 0)), "{told:?}");
    for member in told.iter().filter_map(|p| p.member).collect::<BTreeSet<_>>() {
        let moved: Vec<_> = told.iter().filter(|p| p.member == Some(member)).filter_map(|p| p.moved).collect();
        assert!(moved.windows(2).all(|w| w[0].0 <= w[1].0 && w[0].1 <= w[1].1), "member {member}: {moved:?}");
    }
    group.stop_all();
}
