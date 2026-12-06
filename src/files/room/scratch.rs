//! \[DESIGN\] The files a database grows on its own, held within
//! STORAGE.MAX_BYTES (RULES.md D3420, D3422). No session's change admits
//! them, so the limit is held here.
//!
//! * A checkpoint comes due once what it gives back, the log since the
//!   last and the side files as the limit counts them, is as much as the
//!   room the limit still leaves free (`checkpoint_owed`, RULES.md D3926).
//!   Otherwise the log and the side files grow to CHECKPOINT.AFTER_BYTES,
//!   which may be past the limit, and a recovery reads all of that log
//!   again.
//! * A write that grows a scratch file, a spill file or a state transfer's
//!   staged file, is admitted as a change is, against the database's own
//!   limit with the reserve its checkpoints keep (`admit_scratch`). The
//!   group's room is not asked, as these files are the member's own. A
//!   staged file's growth is admitted with the install's copy of every
//!   byte staged, this growth's among them, as the install copies the
//!   export into place before the staging goes, the state it replaces
//!   removed first. One refused is SQLSTATE 53100,
//!   so the statement, recovery or replay that spilled fails with it, and
//!   it is told at most once a minute (`Event::StorageBound`).

use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Instant;

use super::super::meter::{Moved, Part};
use super::super::{FileClass, FileKind, Handle, Registry};
use super::STAGED_COPIES;
use crate::diagnostics::{Event, StorageBound};
use crate::error::{Code, Result, SqlError, SqlState};

impl Registry {
    /// Whether STORAGE.MAX_BYTES bounds its files, as it does once a limit
    /// is set and the database opened from a directory.
    pub(crate) fn capped(&self) -> bool {
        self.room.max.load(Ordering::Acquire) > 0 && self.meter.rooted()
    }

    /// \[DESIGN\] Whether a checkpoint is due under STORAGE.MAX_BYTES, as
    /// what one gives back, the side files thrice and `logged`, the bytes of
    /// the log since the last, is some and at least the room the limit
    /// still leaves free beside the files and the reserve (RULES.md D3420,
    /// D3926). So it begins while the writes that go on as it runs have as
    /// much room again as those that made it due took, and a limit the
    /// data nearly fills has it due as soon as it gives anything back.
    /// Never with no limit.
    pub(crate) fn checkpoint_owed(&self, logged: u64) -> bool {
        let Some(space) = self.space().filter(|_| self.capped()) else { return false };
        let shadow = self.meter.of(Part::Shadow).saturating_mul(STAGED_COPIES.saturating_add(1));
        let given = shadow.saturating_add(logged);
        given > 0 && given >= space.free()
    }

    /// \[DESIGN\] Admits a write growing the scratch file at `path` by
    /// `grows` bytes, as the module says.
    ///
    /// # Errors
    ///
    /// SQLCODE -918, SQLSTATE 53100, if its own limit leaves no room.
    pub(crate) fn admit_scratch(&self, path: &Path, grows: u64) -> Result<()> {
        let copied = || grows.saturating_add(self.meter.of(Part::Transfer));
        let extra = if FileKind::of(path) == FileKind::Transfer { grows.saturating_add(copied()) } else { grows };
        if self.fits_own(extra) {
            return Ok(());
        }
        self.tell_refused(path, Instant::now());
        Err(scratch_full(path))
    }

    /// Tells a scratch write refused at `now`, unless one was told in the
    /// last minute.
    fn tell_refused(&self, path: &Path, now: Instant) {
        if !self.bound_due(now) {
            return;
        }
        let (used, max) = (self.meter.total(), self.room.max.load(Ordering::Acquire));
        self.tell(&Event::StorageBound { bound: StorageBound::Refused { file: path.display().to_string(), used, max } });
    }
}

impl Handle {
    /// \[DESIGN\] Admits a write of its file that moves its end as `moved`
    /// says, if the file is a scratch file the count holds and the write
    /// grows it (RULES.md D3422).
    ///
    /// # Errors
    ///
    /// As `Registry::admit_scratch`.
    pub(in crate::files) fn admitted(&self, moved: &Moved) -> Result<()> {
        let (Some(cell), Moved::Reached(end)) = (&self.cell, moved) else { return Ok(()) };
        if !self.registry.capped() {
            return Ok(());
        }
        let grows = end.saturating_sub(cell.bytes());
        if grows == 0 || FileKind::of(&self.path).class() != Some(FileClass::Scratch) {
            return Ok(());
        }
        self.registry.admit_scratch(&self.path, grows)
    }
}

/// The refusal of a write growing the scratch file at `path` past
/// STORAGE.MAX_BYTES, of the condition a change past it gives (RULES.md
/// D1482).
fn scratch_full(path: &Path) -> SqlError {
    let why = format!(
        "{} would leave the database's files past STORAGE.MAX_BYTES, with the room its checkpoints keep (RULES.md D3422)",
        path.display()
    );
    SqlError::new(Code::Resources, format!("[DESIGN] {why}")).with_state(SqlState::DISK_FULL)
}

// Unit tests of checkpoints owed and scratch writes admitted (RULES.md
// R-TEST-1).
#[cfg(test)]
mod tests;
