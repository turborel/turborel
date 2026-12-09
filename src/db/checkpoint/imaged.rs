//! \[DESIGN\] The image a checkpoint records (RULES.md D25). It names the
//! database by its id, kept with its files (RULES.md D1641), and where the
//! checkpoint holds its own log stream (RULES.md D1643). It holds the
//! highest transaction id given and the latest commit timestamp apart, so
//! a database opened again moves each counter past its own (RULES.md
//! D1644).

use super::super::State;
use super::super::files::DatabaseFiles;
use super::super::image::Image;
use super::super::snapshot::Snapshot;
use crate::catalog::QualifiedName;
use crate::error::Result;
use crate::log::Lsn;
use crate::sync::lock_builtin;

impl State {
    /// The image of a checkpoint holding every change before `through`,
    /// recovery reading the log from `start`, closed if `clean`, but for
    /// the tables' locators and the database's id.
    ///
    /// # Errors
    ///
    /// `Snapshot::of`'s.
    pub(super) fn image_of(&self, clean: bool, (through, start): (Lsn, Lsn)) -> Result<Image> {
        let mut snapshot = Snapshot::of(self)?;
        // [EXTENSION] RULES.md D2985. The entries whose records are before
        // `through`, which the gate shut makes all of them taken in.
        snapshot.statement_logs.1.retain(|(at, _)| *at < through.0);
        Ok(Image {
            clean,
            through,
            start,
            highest_id: self.tx.highest_id(),
            highest_timestamp: self.tx.latest_commit(),
            wall: self.tx.last_wall(),
            covered: self.tx.covered_image(),
            stamped: self.tx.stamped(),
            global: self.tx.branches.greatest(),
            decided: self.tx.branches.decisions(),
            bounds: self.jobs.ranging().bounds().map(|b| (*b).clone()),
            snapshot,
            // Only the catalog's indexes, not one whose build failed
            // (`Database::create_index`), nor one holding a run of its
            // whole begun, opened unbuilt (RULES.md D4288).
            indexes: self
                .indexes
                .iter()
                .filter(|(name, index)| self.catalog.index(name).is_some() && index.whole_run() != Some(false))
                .map(|(name, index)| (name.clone(), self.index_generation(name), index.locator()))
                .collect(),
            ..Image::default()
        })
    }

    /// \[DESIGN\] Steps 5 and 6 (RULES.md D4040). The plug-ins' sealed
    /// batch and every engine's capture are prepared, then `image` is
    /// recorded with the tables' locators and the database's id, and only
    /// then are they committed (`decided`). A crash before the image is
    /// recorded leaves the files as the last image left them, and one after
    /// has what was prepared committed as the database opens. Returns the
    /// image recorded.
    pub(in crate::db) fn record_image(&self, files: &DatabaseFiles, mut image: Image) -> Result<Image> {
        // The plug-ins' shadowed directories first, so an engine's capture
        // is prepared as its `checkpoint_finish` is called (RULES.md D56).
        self.plugins.prepare_sealed(image.through.0)?;
        for engine in self.engines.values() {
            engine.checkpoint_finish()?;
        }
        image.tables =
            self.storage.iter().map(|(name, storage)| (QualifiedName::clone(name), self.generation_of(name), storage.locator())).collect();
        image.database = files.database;
        self.decided(files, image)
    }

    /// \[DESIGN\] (RULES.md D4040) The image a checkpoint could not
    /// record, if one, recorded and its capture committed. It is called
    /// before a checkpoint captures, as a batch prepared and not committed
    /// is neither committed nor sealed over until its image is recorded.
    ///
    /// # Errors
    ///
    /// As `decided`. The image is then kept for the next.
    pub(in crate::db) fn record_unrecorded(&self, files: &DatabaseFiles) -> Result<()> {
        let unrecorded = lock_builtin(&files.unrecorded).take();
        unrecorded.map_or(Ok(()), |image| self.decided(files, image).map(|_| ()))
    }

    /// Records `image`, its capture prepared, tells the shadowing it is
    /// recorded, and commits what was prepared. An image that cannot be
    /// recorded is kept, for the next checkpoint to record first.
    fn decided(&self, files: &DatabaseFiles, image: Image) -> Result<Image> {
        // [DESIGN] RULES.md D1164. An image equal to the last recorded is
        // not recorded again, so a start that changed nothing leaves its
        // catalog as it was. A catalog in older formats is recorded again,
        // to move it on.
        let recorded = files.catalog.formats_behind() == 0 && files.catalog.last().is_some_and(|last| image.recorded_in(&last));
        if !recorded && let Err(e) = image.encode().and_then(|bytes| files.catalog.record(&bytes, self.compact_after())) {
            *lock_builtin(&files.unrecorded) = Some(image);
            return Err(e);
        }
        files.shadows.decide(image.through.0);
        self.plugins.decide(image.through.0);
        self.plugins.commit_sealed()?;
        for engine in self.engines.values() {
            engine.checkpoint_commit()?;
        }
        Ok(image)
    }
}
