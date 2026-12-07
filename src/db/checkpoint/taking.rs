//! \[DESIGN\] A checkpoint taken and timed (RULES.md D25, D810). It runs
//! the steps of the parent module and times them for
//! `Event::CheckpointTaken`. It times the whole, the writers held, the
//! record's sync and the captures made durable, and counts the pages
//! written to the tables file meanwhile. So an operator sees what a
//! checkpoint costs the work going on.

use std::sync::atomic::Ordering;
use std::time::Instant;

use super::super::files::DatabaseFiles;
use super::super::{Database, api};
use crate::diagnostics::CheckpointTook;
use crate::error::Result;
use crate::threads::Turned;

impl Database {
    /// `checkpoint`'s work, and what it took.
    pub(super) fn take_checkpoint(&self) -> Result<CheckpointTook> {
        let began = Instant::now();
        let files = self.files()?.ok_or_else(|| api("[DESIGN] only a database opened from its files takes checkpoints"))?;
        let written = pages_written(&files);
        let _whole = files.checkpointer.whole.take("a checkpoint")?;
        let turn = files.checkpointer.taking.take("a checkpoint")?;
        let current = self.snapshot()?;
        let mut took = CheckpointTook::default();
        if matches!(current.tx.held(), Some(crate::txn::Held::Following)) {
            self.take_following_checkpoint(&files)?;
        } else {
            self.take_shut(&files, turn, &mut took)?;
        }
        took.micros = micros(began);
        took.pages = pages_written(&files).saturating_sub(written);
        Ok(took)
    }

    /// Steps 1 to 7 of a checkpoint not following, the checkpoints' `turn`
    /// held, timed into `took`.
    fn take_shut(&self, files: &DatabaseFiles, turn: Turned<'_>, took: &mut CheckpointTook) -> Result<()> {
        let current = self.snapshot()?;
        // [DESIGN] RULES.md D4040. The last checkpoint's image first, if it
        // could not be recorded, so its capture is committed before this
        // one seals.
        current.record_unrecorded(files)?;
        // [DESIGN] RULES.md D2753. Each index method writes anew what its
        // open would otherwise rebuild, before the gate shuts, so writers
        // go on as it writes, and the capture holds what it wrote.
        current.methods.values().try_for_each(|method| method.fold())?;
        // Not while an index is built, because a checkpoint records only
        // indexes ready to be read (`Database::create_index`).
        let shutting = Instant::now();
        let shut = loop {
            current.tx.wait_for_builds();
            let shut = current.tx.gate.shut();
            if !current.tx.building() && !current.tx.is_defining() {
                break shut;
            }
            // [DESIGN] RULES.md D4147. Nor while a definition is logged and
            // not yet published, so the image never passes a record its
            // catalog lacks.
            drop(shut);
            self.wait_defined(&current.tx)?;
        };
        // Taken with the gate shut, so no definition is half published.
        let st = self.snapshot()?;
        let (image, counted) = st.capture_checkpoint(super::Ending::NotClean)?;
        let stale = st.hold_stale();
        drop(shut);
        took.shut_micros = micros(shutting);
        // Writers go on. The entries of what awaited collection as the
        // pages were captured are logged before the record that syncs them.
        let logged = st.log_stale(&stale, image.through);
        drop(stale);
        // The turn let go while the record is synced (step 4), then taken
        // again to record the image.
        let syncing = Instant::now();
        let synced = logged.and_then(|()| st.sync_checkpoint_record(turn, &image));
        took.sync_micros = micros(syncing);
        let finishing = Instant::now();
        let recorded = synced.and_then(|end| {
            let _turn = files.checkpointer.taking.take("a checkpoint")?;
            st.record_and_truncate(files, image).map(|()| end)
        });
        took.finish_micros = micros(finishing);
        let end = recorded.as_ref().ok().copied();
        st.counted_if(recorded.map(|_| ()), counted)?;
        files.checkpointer.taken.fetch_add(1, Ordering::Relaxed);
        // [DESIGN] RULES.md D3960. The period to the next by time begins.
        if let Some(end) = end {
            files.checkpointer.period.begin(st.clock.now(), end);
        }
        Ok(())
    }
}

/// The microseconds since `from`.
fn micros(from: Instant) -> u64 {
    u64::try_from(from.elapsed().as_micros()).unwrap_or(u64::MAX)
}

/// The pages written to the tables file of `files` since it was opened,
/// written back or captured (`Pager::captured`). It is 0 for a database
/// with no tables file.
fn pages_written(files: &DatabaseFiles) -> u64 {
    files.data.as_ref().and_then(|(pool, file)| pool.pager_counts(*file).ok()).map_or(0, |counts| counts.writes)
}
