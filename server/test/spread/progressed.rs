//! The progress of a part spread over the members of its replica group
//! (RULES.md D2645). Each member tells the rows it read with each morsel
//! it gives, and the node reading the part shows them beside its own.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use super::group::Group;
use super::{made, reader, spread};
use crate::replication::eventually;

/// Verifies: [EXTENSION] RULES.md D2645. A grouping's part spread over
/// the two other members of its group shows, at the end of each batch
/// read here and as each member tells, rows done by each member that ran
/// morsels of it, under the scan's node, beside the node's own. Every
/// member's count is known and some member tells rows it read, which a
/// count given to a copy of the scan's watch never does. Each member's
/// rows never fall, at most two members count, and the statement ended
/// leaves no progress.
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
    group.stop_all();
}
