//! \[EXTENSION\] A space restored in place, as a cluster's range is
//! (RULES.md D3752). The intent, object `-i` of the space, decides the
//! restore and names the kept checkpoint, pinned at the directory's `-i`,
//! the branch and the timeline. The space's journal, if one acknowledges
//! its commits, is ended before the intent is put, and the space is put
//! back by one more manifest naming the checkpoint's files and no journal
//! (RULES.md D3755). The intent goes once the restored database is
//! checkpointed, the pin and the records' object `-j` after it.

use std::path::{Path, PathBuf};

use super::keys;
use super::manifest::{Descriptor, Manifest, Pin};
use super::space::newest;
use super::versions::first_manifest;
use super::{StoreFileSystem, get, get_if, put_new};
use crate::error::Result;

/// \[EXTENSION\] The pin a restore in place of `dir` holds its checkpoint
/// by. It names no space a copy could be (RULES.md D3752).
fn restore_pin(dir: &Path) -> PathBuf {
    dir.join(keys::INTENT)
}

/// The refusal of `why`, a misuse of the API.
fn refused(why: &str) -> crate::error::SqlError {
    crate::error::SqlError::new(crate::error::Code::Api, format!("[EXTENSION] RULES.md D3752: {why}"))
}

impl StoreFileSystem {
    /// `Versions::intend_restore`: the space's journal ended, the
    /// checkpoint pinned, then the intent put.
    pub(super) fn intend_in_place(&self, dir: &Path, intent: &Descriptor) -> Result<()> {
        let space = self.locked_space(dir)?;
        let name = keys::marked(&space.name, keys::INTENT);
        if get_if(&self.shared, &name)?.is_some() {
            return Err(refused(&format!("a restore in place of {} is decided already", dir.display())));
        }
        // [EXTENSION] RULES.md D3755. No journal outlives the decision, so
        // none is replayed over the space put back.
        space.end_journal(&self.shared)?;
        self.kept_manifest(&space, intent.checkpoint)?;
        space.pin(&self.shared, Pin { copy: restore_pin(dir), through: intent.checkpoint })?;
        if put_new(&self.shared, &name, &intent.encode())? { Ok(()) } else { Err(crate::disk::io::locked(dir)) }
    }

    /// `Versions::restore_intent`: the intent, if one is put.
    pub(super) fn intent_in_place(&self, dir: &Path) -> Result<Option<Descriptor>> {
        let name = keys::marked(&keys::space_name(dir), keys::INTENT);
        get_if(&self.shared, &name)?.map(|bytes| Descriptor::decode(&name, &bytes)).transpose()
    }

    /// `Versions::rewind`: the manifest `rewound` makes, put after the
    /// newest.
    pub(super) fn rewind_in_place(&self, dir: &Path, intent: &Descriptor) -> Result<()> {
        let name = keys::space_name(dir);
        let last = newest(&self.shared, &name)?.ok_or_else(|| refused(&format!("{} has no manifest", dir.display())))?;
        let Some(seq) = last.kept.iter().find(|k| k.through == intent.checkpoint).map(|k| k.seq) else {
            return Err(refused(&format!("checkpoint {} of {} is not kept", intent.checkpoint, dir.display())));
        };
        let at = Manifest::decode(&keys::manifest(&name, seq), &get(&self.shared, &keys::manifest(&name, seq))?)?;
        let rewound = rewound(&last, at, intent.branch);
        if put_new(&self.shared, &keys::manifest(&name, rewound.seq), &rewound.encode())? {
            Ok(())
        } else {
            Err(crate::disk::io::locked(dir))
        }
    }

    /// `Versions::end_restore_in_place`: the intent removed.
    pub(super) fn end_in_place(&self, dir: &Path) -> Result<()> {
        let name = keys::marked(&keys::space_name(dir), keys::INTENT);
        if get_if(&self.shared, &name)?.is_some() {
            self.shared.store.remove(&name)?;
        }
        Ok(())
    }

    /// `Versions::let_go_restore`: the pin and the records' object let go,
    /// unless an intent stands.
    pub(super) fn let_go_in_place(&self, dir: &Path) -> Result<()> {
        if self.intent_in_place(dir)?.is_some() {
            return Ok(());
        }
        let space = self.locked_space(dir)?;
        let pin = restore_pin(dir);
        if space.live()?.pins.iter().any(|p| p.copy == pin) {
            space.unpin(&self.shared, &pin)?;
        }
        let log = keys::marked(&keys::space_name(dir), keys::RESTORE_LOG);
        if get_if(&self.shared, &log)?.is_some() {
            self.shared.store.remove(&log)?;
        }
        Ok(())
    }
}

/// The manifest after `last` that puts its space back to the checkpoint
/// whose manifest is `at`, as `Versions::rewind` says: `at`'s files and
/// directories but its log and member file, which the opening makes anew
/// as a copy's does, numbered and claimed after `last`, its pins, and its
/// checkpoints through `branch` or pinned. It names no journal, so the
/// claim that follows replays none and clears any left (RULES.md D3755).
fn rewound(last: &Manifest, at: Manifest, branch: u64) -> Manifest {
    let next_file = last.next_file.max(at.next_file);
    let first = first_manifest(at);
    let pinned = |through: u64| last.pins.iter().any(|p| p.through == through);
    let kept = last.kept.iter().filter(|k| k.through <= branch || pinned(k.through)).copied().collect();
    Manifest {
        seq: last.seq.saturating_add(1),
        epoch: last.epoch,
        next_file,
        dirs: first.dirs,
        files: first.files,
        pins: last.pins.clone(),
        kept,
        journal: None,
    }
}

// Unit tests of a space put back (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::store::manifest::Kept;

    /// Verifies: [EXTENSION] RULES.md D3752. A space put back to a
    /// checkpoint names that checkpoint's files but its log, after the
    /// newest manifest and of its claim, keeps every pin, and keeps the
    /// checkpoints through the branch and those pinned, not the others.
    #[test]
    fn a_space_is_put_back_to_its_checkpoint() {
        let kept = |through: u64, seq: u64| Kept { through, start: through, seq, wall: 0, taken: 0 };
        let entry = |id: u64| super::super::manifest::FileEntry { id, size: 1, leaves: super::super::manifest::Leaves::Inline(Vec::new()) };
        let mut at = Manifest { seq: 3, epoch: 2, next_file: 4, ..Manifest::default() };
        at.files.insert(PathBuf::from("data"), entry(1));
        at.files.insert(Path::new(crate::db::LOG_DIR).join("seg"), entry(2));
        let mut last = Manifest { seq: 9, epoch: 5, next_file: 8, ..Manifest::default() };
        last.journal = Some(super::super::manifest::Mark { id: "j".into(), covered: 4 });
        last.files.insert(PathBuf::from("data"), entry(6));
        last.pins = vec![Pin { copy: PathBuf::from("/c"), through: 30 }];
        last.kept = vec![kept(10, 3), kept(20, 6), kept(30, 7), kept(40, 8)];
        let rewound = rewound(&last, at, 15);
        assert_eq!((rewound.seq, rewound.epoch, rewound.next_file), (10, 5, 8));
        assert_eq!(rewound.files.keys().collect::<Vec<_>>(), [Path::new("data")]);
        assert_eq!(rewound.files[Path::new("data")].id, 1, "the checkpoint's file");
        assert_eq!(rewound.pins.len(), 1);
        assert_eq!(rewound.journal, None, "no journal is replayed over it");
        assert_eq!(rewound.kept.iter().map(|k| k.through).collect::<Vec<_>>(), [10, 30], "through the branch, and pinned");
    }
}
