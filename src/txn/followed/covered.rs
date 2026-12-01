//! \[DESIGN\] The covered timestamp of a following database (RULES.md
//! D1502, D1503, D1504). It is the timestamp below which every commit of
//! the log it follows is applied, so a snapshot there reads what the
//! primary's snapshot there read.
//!
//! Commit timestamps are taken before commit records are appended, with no
//! lock in common, so their order is not the log's. Each commit record
//! holds its floor, the primary's stable timestamp as it was appended.
//! Every commit at or below it had ended, so its record is earlier in the
//! log, or it wrote none. An abort record names the commit timestamp its
//! transaction took and committed nothing at, if a later record may have
//! been appended before its timestamp ended (`clock/follow.rs`).
//!
//! The covered timestamp is the highest floor applied, moved on over each
//! timestamp after it that a commit or an abort record applied names, one
//! after another. It moves only once a replay's changes are applied, and
//! their index entries made, so no reader sees part of a commit. The
//! commits applied above it are held with the positions of their records.
//! The position a reader may wait for (`Database::applied_position`) is
//! the last replayed if none is held, else the one before the first held.

use std::collections::BTreeMap;

use super::super::{Timestamp, Transactions};
use super::Following;
use crate::log::Lsn;
use crate::sync::lock_builtin;

/// \[DESIGN\] What a following database applied of the log's timestamps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Covered {
    /// The covered timestamp.
    through: Timestamp,
    /// The highest floor of a commit record applied.
    floor: Timestamp,
    /// Each timestamp past `through` that a record applied names, with the
    /// position of its record if it is a commit's.
    above: BTreeMap<Timestamp, Option<Lsn>>,
}

/// The end of a transaction a following database applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ended {
    /// Committed at `at`, its record at `position` holding `floor`.
    Committed {
        /// Its commit timestamp.
        at: Timestamp,
        /// Its record's floor.
        floor: Timestamp,
        /// Its record's position.
        position: Lsn,
    },
    /// Rolled back, having taken this commit timestamp.
    Abandoned(Timestamp),
}

impl Covered {
    /// Covered through `through`, with the abort records of `abandoned`
    /// applied past it, as an image holds them (`db/image.rs`).
    pub(crate) fn of(through: Timestamp, abandoned: &[Timestamp]) -> Covered {
        let above = abandoned.iter().filter(|&&at| at > through).map(|&at| (at, None)).collect();
        Covered { through, floor: through, above }
    }

    /// The covered timestamp.
    pub(crate) fn through(&self) -> Timestamp {
        self.through
    }

    /// The timestamps past it that abort records applied name, in order.
    pub(crate) fn abandoned(&self) -> Vec<Timestamp> {
        self.above.iter().filter(|(_, position)| position.is_none()).map(|(&at, _)| at).collect()
    }

    /// Whether a commit applied is past it, so its versions are not yet
    /// read.
    pub(crate) fn holds_commits(&self) -> bool {
        self.above.values().any(Option::is_some)
    }

    /// Notes `ended`, applied. The covered timestamp is not moved yet.
    pub(crate) fn note(&mut self, ended: Ended) {
        let (at, position) = match ended {
            Ended::Committed { at, floor, position } => {
                self.floor = self.floor.max(floor);
                (at, Some(position))
            }
            Ended::Abandoned(at) => (at, None),
        };
        if at > self.through {
            self.above.insert(at, position);
        }
    }

    /// Moves the covered timestamp to the highest floor noted, and on over
    /// each timestamp noted after it, one after another. It answers the
    /// covered timestamp.
    pub(crate) fn settle(&mut self) -> Timestamp {
        self.through = self.through.max(self.floor);
        let mut later = self.above.split_off(&self.through.saturating_add(1));
        while let Some(entry) = later.first_entry().filter(|e| *e.key() == self.through.saturating_add(1)) {
            self.through = *entry.key();
            entry.remove();
        }
        self.above = later;
        self.through
    }

    /// The highest position at or before which every commit applied is
    /// read, of a database that replayed through `replayed`.
    pub(crate) fn position(&self, replayed: Lsn) -> Lsn {
        let first = self.above.values().flatten().min();
        first.map_or(replayed, |held| Lsn(held.0.saturating_sub(1)).min(replayed))
    }
}

impl Transactions {
    /// It follows a log from now, standing where `following` says, its
    /// clock reading at its covered timestamp (`clock/follow.rs`).
    pub(crate) fn follow_from(&self, following: Following) {
        self.clock.follow_from(following.covered.through);
        *lock_builtin(&self.following) = following;
    }

    /// Whether it follows a log, its clock reading at its covered
    /// timestamp.
    pub(crate) fn follows(&self) -> bool {
        self.clock.follows()
    }

    /// It is given a log's records to follow, and follows from now, if it
    /// did not already. Its own commits are all ended, so its covered
    /// timestamp begins at its durable timestamp.
    pub(crate) fn begin_following(&self) {
        if !self.clock.follows() {
            let mut following = lock_builtin(&self.following).clone();
            following.covered = Covered::of(self.clock.durable(), &[]);
            self.follow_from(following);
        }
    }

    /// \[DESIGN\] The highest commit timestamp a version it holds may carry,
    /// for an image (`db/image.rs`, RULES.md D1607).
    pub(crate) fn stamped(&self) -> Timestamp {
        self.clock.stamped()
    }

    /// \[DESIGN\] Its files, as it opened, hold versions stamped through
    /// `at`, so an image it takes names none lower (RULES.md D1607).
    pub(crate) fn holds_stamped(&self, at: Timestamp) {
        self.clock.seen(at);
    }

    /// The covered timestamp, and the abort records past it, for an image
    /// (`db/image.rs`). A primary's is its stable timestamp, which every
    /// commit has reached as its checkpoint holds writers out.
    pub(crate) fn covered_image(&self) -> Covered {
        if self.clock.follows() { lock_builtin(&self.following).covered.clone() } else { Covered::of(self.clock.stable(), &[]) }
    }

    /// Notes each of `ended`, the ends a replay applied (`Covered::note`).
    pub(crate) fn note_ended(&self, ended: impl Iterator<Item = Ended>) {
        let mut following = lock_builtin(&self.following);
        for end in ended {
            let (Ended::Committed { at, .. } | Ended::Abandoned(at)) = end;
            self.clock.seen(at);
            following.covered.note(end);
        }
    }

    /// Moves the covered timestamp over what was noted, its replay's
    /// changes applied and their index entries made, and the clock with
    /// it. Through where it has replayed is `replayed` from now.
    pub(crate) fn settle_covered(&self, replayed: Lsn) {
        let mut following = lock_builtin(&self.following);
        following.replayed = following.replayed.max(replayed);
        let through = following.covered.settle();
        self.clock.follow_to(through);
    }

    /// The highest position at or before which every commit it applied is
    /// read (`Covered::position`).
    pub(crate) fn covered_position(&self) -> Lsn {
        let following = lock_builtin(&self.following);
        following.covered.position(following.replayed)
    }

    /// It is promoted, and follows no more. Its clock moves past every id
    /// and timestamp it was given, so what it applied is read, and each
    /// commit from now is later.
    pub(crate) fn unfollow(&self) {
        self.clock.unfollow();
        let mut following = lock_builtin(&self.following);
        following.covered = Covered::of(self.clock.durable(), &[]);
    }
}

// Unit tests of the covered timestamp (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    fn committed(at: Timestamp, floor: Timestamp, position: u64) -> Ended {
        Ended::Committed { at, floor, position: Lsn(position) }
    }

    /// Verifies: [DESIGN] RULES.md D1502, D1503. The covered timestamp is
    /// the highest floor, moved on over each timestamp noted after it, one
    /// after another, and only once settled. A timestamp missing holds it
    /// until a record names it or a floor passes it. An abort record's
    /// timestamp fills a gap as a commit's does.
    #[test]
    fn the_covered_timestamp_moves_over_what_is_named_in_order() {
        let mut covered = Covered::of(4, &[]);
        covered.note(committed(7, 4, 30));
        covered.note(committed(5, 4, 31));
        assert_eq!(covered.through(), 4, "not settled");
        assert_eq!(covered.settle(), 5, "6 is not named");
        assert!(covered.holds_commits());
        covered.note(Ended::Abandoned(6));
        assert_eq!(covered.settle(), 7, "6 abandoned");
        assert!(!covered.holds_commits());
        covered.note(committed(12, 10, 40));
        assert_eq!(covered.settle(), 10, "the floor passes 8 and 9");
        covered.note(committed(11, 9, 41));
        assert_eq!(covered.settle(), 12);
        covered.note(committed(3, 2, 42));
        assert_eq!((covered.settle(), covered.holds_commits()), (12, false), "one covered already is not held");
    }

    /// Verifies: [DESIGN] RULES.md D1504. With no commit held past the
    /// covered timestamp, the position read is the last replayed. With
    /// some, it is the one before the first held, whatever their
    /// timestamps' order, and never past the last replayed.
    #[test]
    fn the_position_read_stops_before_the_first_commit_held() {
        let mut covered = Covered::of(1, &[]);
        assert_eq!(covered.position(Lsn(50)), Lsn(50));
        covered.note(committed(4, 1, 31));
        covered.note(committed(3, 1, 20));
        covered.note(Ended::Abandoned(5));
        covered.settle();
        assert_eq!(covered.position(Lsn(50)), Lsn(19));
        assert_eq!(covered.position(Lsn(10)), Lsn(10));
        covered.note(committed(2, 1, 33));
        covered.settle();
        assert_eq!((covered.through(), covered.position(Lsn(50))), (5, Lsn(50)));
    }

    /// Verifies: [DESIGN] RULES.md D1503. An image's covered timestamp
    /// keeps the abort records applied past it, and one it covers is not
    /// kept.
    #[test]
    fn an_image_keeps_the_aborts_past_the_covered_timestamp() {
        let mut covered = Covered::of(8, &[6, 10, 12]);
        assert_eq!(covered.abandoned(), vec![10, 12]);
        covered.note(committed(9, 8, 3));
        assert_eq!((covered.settle(), covered.abandoned()), (10, vec![12]));
    }
}
