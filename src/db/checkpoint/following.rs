//! \[DESIGN\] A checkpoint of a following database (RULES.md D25, D57). Its
//! log is its replica's, which it never writes, so it logs nothing. Taking
//! turns with its replay, it collects every table's garbage, so no entry of
//! a version awaiting collection needs logging (`Change::Stale`). It is
//! refused while a reader still holds one. Then every engine captures what
//! it holds through the position after the last record replayed, and the
//! image is recorded, and kept by its store if it is on one (RULES.md
//! D3106). Recovery is to read the log from the first record of
//! the oldest transaction it holds, whose records it applies only as the
//! transaction ends (`db/standby.rs`). Opened again, the database recovers
//! from that image, and follows from there (`db/standby/reopen.rs`). No
//! checkpoint is taken before it has replayed again what the checkpoint it
//! was opened from holds.

use super::super::files::DatabaseFiles;
use super::super::{Database, State, api};
use crate::error::{Code, Result, SqlError};
use crate::log::Lsn;
use crate::sync::lock_builtin;
use crate::txn::FollowedRecords;

impl Database {
    /// `take_checkpoint`'s work for a following database, its turn taken, as
    /// the module says.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 before it replayed again what the checkpoint it was
    /// opened from holds. SQLCODE -911 while a reader holds a version
    /// awaiting collection, or an index holds a run of its whole begun and
    /// not ended, and -914 while a table is damaged. Else as an
    /// engine or the catalog fails.
    pub(super) fn take_following_checkpoint(&self, files: &DatabaseFiles) -> Result<()> {
        let current = self.snapshot()?;
        let _replaying = current.tx.replaying.take("a checkpoint")?;
        let st = self.snapshot()?;
        // [DESIGN] RULES.md D4040. The last image first, if it could not be recorded.
        st.record_unrecorded(files)?;
        let following = lock_builtin(&st.tx.following).clone();
        let through = Lsn(following.replayed.0.saturating_add(1));
        if through < following.image {
            return Err(api(
                "[DESIGN] RULES.md D57: a following database takes no checkpoint until it replays again what it was opened from",
            ));
        }
        runs_ended(&st)?;
        // [DESIGN] RULES.md D1503. A commit applied past the covered
        // timestamp reads through versions in the undo store, which its
        // files would not hold.
        if following.covered.holds_commits() {
            return Err(SqlError::new(
                Code::Conflict,
                "[DESIGN] RULES.md D1503: a commit applied is not yet covered: a following database's checkpoint waits for it",
            ));
        }
        if let Some(table) = st.damaged_tables().first() {
            return Err(SqlError::new(Code::Damaged, format!("[DESIGN] {table} is damaged: no checkpoint is taken until it is repaired")));
        }
        let tables = st.catalog.tables();
        st.gc_waiting(tables.iter().map(|t| &t.name));
        if let Some(table) = st.owing() {
            return Err(SqlError::new(
                Code::Io,
                format!(
                    "[DESIGN] RULES.md D57: index entries of {table} could not be taken back: a following database's checkpoint waits for them"
                ),
            ));
        }
        let as_of = st.tx.stable();
        for table in tables.iter().map(|t| &t.name) {
            let storage = st.storage_of(table)?;
            if std::sync::Arc::clone(storage).garbage(as_of).next().is_some() {
                return Err(SqlError::new(
                    Code::Conflict,
                    format!("[DESIGN] RULES.md D57: a reader holds versions of {table}: a following database's checkpoint waits for it"),
                ));
            }
        }
        // [DESIGN] RULES.md D2753. As a checkpoint not following does, with
        // replay held, so nothing writes the indexes meanwhile.
        st.methods.values().try_for_each(|method| method.fold())?;
        let counted = st.tx.captured(through);
        st.capture_engines(through)?;
        let held = lock_builtin(&st.tx.followed).values().filter_map(FollowedRecords::first).min();
        let image = st.image_of(false, (through, held.map_or(through, |first| first.min(through))))?;
        // [EXTENSION] RULES.md D3106. Kept by its store if it is on one, as
        // a page node's database is, so a compute node opens from it.
        let start = st.record_kept(files, image)?;
        st.tx.checkpointed(counted);
        // The group's log before what the image and the checkpoints kept
        // hold may go, as the replica's retention says (RULES.md D57).
        let log = st.file_log()?;
        log.truncate_before(start)
    }
}

/// \[DESIGN\] (RULES.md D1584) Refuses a following checkpoint while an
/// index holds a run of its whole structure begun and not ended. Its
/// files would hold part of the structure and lose that the run was
/// begun, so opened again it would serve that part. Recovering from the
/// checkpoint before, it replays the run's start again.
///
/// # Errors
///
/// SQLCODE -911 naming the index.
fn runs_ended(st: &State) -> Result<()> {
    let Some((name, _)) = st.indexes.iter().find(|(_, index)| index.whole_run() == Some(false)) else { return Ok(()) };
    Err(SqlError::new(
        Code::Conflict,
        format!(
            "[DESIGN] RULES.md D1584: index {name} holds a run of its whole begun and not ended: a following database's checkpoint waits for it"
        ),
    ))
}
