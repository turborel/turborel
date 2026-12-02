//! \[EXTENSION\] The bytes a database's backups and archive hold, as its
//! history records them (RULES.md D2531). The history is read once and
//! then appended to, so its entries are folded into these sums as it is
//! read and as each is appended. A read of them is a lock and a copy, and
//! no history is walked again.
//!
//! A backup counts the bytes it wrote once its latest entry says it
//! completed. One running, failed, cancelled or found gone by a rescan
//! counts none, as a running one's bytes are not known whole and the rest
//! leave none, or none the target still holds. A segment counts its bytes
//! from its archiving until its removal past the retention.

use std::collections::BTreeMap;

use crate::backup::history::{BackupState, Entry};

/// \[EXTENSION\] What the history says its backups and archive hold.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HeldBytes {
    /// The bytes of the backups completed.
    pub backup_bytes: u64,
    /// The bytes of the archive's segments not removed.
    pub archive_bytes: u64,
}

/// The sums, and each backup's and segment's bytes they hold, so an entry
/// that changes one moves them by its difference.
#[derive(Debug, Default)]
pub(super) struct Held {
    /// Each backup's bytes counted, by id and location.
    backups: BTreeMap<(String, String), u64>,
    /// Each segment's bytes, by location, timeline and first position.
    segments: BTreeMap<(String, u32, u64), u64>,
    sums: HeldBytes,
}

impl Held {
    /// The sums of `entries`, oldest first.
    pub(super) fn of(entries: &[Entry]) -> Held {
        let mut held = Held::default();
        for entry in entries {
            held.add(entry);
        }
        held
    }

    /// The sums now.
    pub(super) fn sums(&self) -> HeldBytes {
        self.sums
    }

    /// `entry`, appended, folded in.
    pub(super) fn add(&mut self, entry: &Entry) {
        match entry {
            Entry::Backup(b) => {
                let counted = if b.state == BackupState::Completed { b.bytes } else { 0 };
                let before = self.backups.insert((b.id.clone(), b.location.clone()), counted).unwrap_or(0);
                self.sums.backup_bytes = self.sums.backup_bytes.saturating_sub(before).saturating_add(counted);
            }
            Entry::Archived(s) => {
                let before = self.segments.insert((s.location.clone(), s.timeline, s.first.0), s.bytes).unwrap_or(0);
                self.sums.archive_bytes = self.sums.archive_bytes.saturating_sub(before).saturating_add(s.bytes);
            }
            Entry::Removed(s) => {
                let before = self.segments.remove(&(s.location.clone(), s.timeline, s.first.0)).unwrap_or(0);
                self.sums.archive_bytes = self.sums.archive_bytes.saturating_sub(before);
            }
            Entry::Point { .. } | Entry::Restored { .. } | Entry::Began { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::BackupKind;
    use crate::backup::history::{BackupEntry, SegmentEntry};
    use crate::log::Lsn;

    /// A backup `id`'s entry in state `state`, of `bytes`.
    fn backup(id: &str, state: BackupState, bytes: u64) -> Entry {
        Entry::Backup(BackupEntry {
            id: id.into(),
            location: "dir:t".into(),
            kind: BackupKind::Full,
            parent: String::new(),
            timeline: 1,
            from: Lsn(0),
            stop: Lsn(0),
            bytes,
            state,
            label: String::new(),
            started: 0,
            ended: 0,
        })
    }

    /// A segment from `first` of `bytes`.
    fn segment(first: u64, bytes: u64) -> SegmentEntry {
        SegmentEntry { location: "dir:a".into(), timeline: 1, first: Lsn(first), last: Lsn(first), bytes, wall: 0 }
    }

    /// Verifies: [EXTENSION] RULES.md D2531. A backup counts its bytes once
    /// completed and none running, and none again once found gone; a
    /// segment counts from its archiving to its removal; and the sums
    /// folded entry by entry are those of the whole history folded at once.
    #[test]
    fn backups_count_once_completed_and_segments_until_removed() {
        let entries = [
            backup("a", BackupState::Running, 0),
            backup("a", BackupState::Completed, 100),
            backup("b", BackupState::Running, 0),
            Entry::Archived(segment(1, 10)),
            Entry::Archived(segment(2, 20)),
            backup("c", BackupState::Completed, 7),
            backup("c", BackupState::Gone, 7),
            Entry::Removed(segment(1, 10)),
            backup("d", BackupState::Failed, 3),
        ];
        let mut stepped = Held::default();
        let mut sums = Vec::new();
        for e in &entries {
            stepped.add(e);
            sums.push(stepped.sums());
        }
        let at = |backup_bytes, archive_bytes| HeldBytes { backup_bytes, archive_bytes };
        assert_eq!(sums[0], at(0, 0), "running counts none");
        assert_eq!(sums[1], at(100, 0), "completed");
        assert_eq!(sums[4], at(100, 30), "two segments");
        assert_eq!(sums[5], at(107, 30));
        assert_eq!(sums[6], at(100, 30), "gone counts none");
        assert_eq!(sums[7], at(100, 20), "removed");
        assert_eq!(sums[8], at(100, 20), "failed counts none");
        assert_eq!(Held::of(&entries).sums(), stepped.sums(), "the fold at once");
        assert_eq!(Held::of(&[Entry::Removed(segment(9, 5))]).sums(), at(0, 0), "a removal of one never counted");
    }
}
