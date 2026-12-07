//! Unit tests of the reports of each member's room, kept and told
//! (RULES.md D1483).

use turborel::files::{Space, UNBOUNDED};

use super::{REPORT_TICKS, Rooms};
use crate::{ANSWER, ReplicaId};

/// A room of `used` bytes with a reserve of 10 under the limit `max`.
fn room(used: u64, max: u64) -> Space {
    Space { used, reserve: 10, max }
}

/// Verifies: [DESIGN] RULES.md D1483. A member's report is kept as the
/// last it told, and the least room among the members linked is given,
/// none told meaning no bound. A report of the driver's own start, one cut
/// short, one with bytes after it and one of another tag are dropped. A
/// member past its limit leaves no room at all, and one with no limit any.
#[test]
fn the_least_room_of_the_members_linked_is_kept() {
    let mut rooms = Rooms::new(7);
    let mut other = Rooms::new(8);
    let members = [ReplicaId(1), ReplicaId(2), ReplicaId(3)];
    assert_eq!(rooms.least(&members), UNBOUNDED, "none told");
    rooms.heard(ReplicaId(2), &other.report(room(50, 100)));
    assert_eq!(rooms.least(&members), 41, "100 less 50 and the reserve, and one more");
    rooms.heard(ReplicaId(3), &other.report(room(95, 100)));
    assert_eq!(rooms.least(&members), 0, "past its limit with its reserve");
    assert_eq!(rooms.least(&[ReplicaId(1), ReplicaId(2)]), 41, "a member not linked is not judged");
    rooms.heard(ReplicaId(3), &other.report(room(95, 0)));
    assert_eq!(rooms.least(&[ReplicaId(3)]), UNBOUNDED, "no limit");
    let own = rooms.report(room(99, 100));
    rooms.heard(ReplicaId(1), &own);
    let cut = other.report(room(99, 100));
    rooms.heard(ReplicaId(1), &cut[..cut.len() - 1]);
    let mut longer = cut.clone();
    longer.push(0);
    rooms.heard(ReplicaId(1), &longer);
    let mut tagged = cut;
    if let Some(tag) = tagged.first_mut() {
        *tag = ANSWER;
    }
    rooms.heard(ReplicaId(1), &tagged);
    assert_eq!(rooms.least(&members), 41, "none of the four kept");
    other.own = None;
    assert_eq!(other.due(), None, "no room of its own, none told");
}

/// Verifies: [DESIGN] RULES.md D1483. A room is told at the first tick
/// it is known, at once as it changes, and unchanged again only every
/// `REPORT_TICKS` ticks. MC/DC of the test of a room told before: told and
/// the same waits, told and changed is sent, none told is sent.
#[test]
fn a_room_is_told_as_it_changes_and_again_unchanged() {
    let mut rooms = Rooms::new(1);
    rooms.own = Some(room(5, 100));
    let first = rooms.due().expect("none told before");
    let mut heard = Rooms::new(2);
    heard.heard(ReplicaId(1), &first);
    assert_eq!(heard.least(&[ReplicaId(1)]), 86);
    for _ in 1..REPORT_TICKS {
        assert_eq!(rooms.due(), None, "told and the same");
    }
    assert_eq!(rooms.due(), Some(first), "again after REPORT_TICKS");
    rooms.own = Some(room(6, 100));
    assert!(rooms.due().is_some(), "told and changed");
}

/// Verifies: [DESIGN] RULES.md D4271. The room a refused fetch's limit
/// counts is the room looked at less the bytes a state transfer's staging
/// held then, the reserve and the limit as they were, and none with no
/// room looked at. Regression test (R-TEST-7). The limit told counted the
/// staging the refused fetch let go, so it was past the least that admits
/// the export by as much as was staged.
#[test]
fn the_room_kept_leaves_the_staging_out() {
    let mut rooms = Rooms::new(7);
    assert_eq!(rooms.kept(), None, "none looked at");
    rooms.own = Some(room(1000, 5000));
    rooms.staged = 400;
    assert_eq!(rooms.kept(), Some(room(600, 5000)));
    rooms.staged = 2000;
    assert_eq!(rooms.kept(), Some(room(0, 5000)), "saturating");
}
