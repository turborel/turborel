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
            snapshot,
            // Only the catalog's indexes, not one whose build failed (`Database::create_index`).
            indexes: self
                .indexes
                .iter()
                .filter(|(name, _)| self.catalog.index(name).is_some())
                .map(|(name, index)| (name.clone(), self.index_generation(name), index.locator()))
                .collect(),
            ..Image::default()
        })
    }

    /// \[DESIGN\] Steps 5 and 6 (RULES.md D4040). The plug-ins' sealed
    /// batch and every engine's capture are prepared, then `image` is
    /// recorded with the tables' locators and the database's id, and only
    /// then are they committed. A crash before the image is recorded leaves
    /// the files as the last image left them, and one after has what was
    /// prepared committed as the database opens. Returns the image
    /// recorded.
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
        // [DESIGN] RULES.md D1164. An image equal to the last recorded is
        // not recorded again, so a start that changed nothing leaves its
        // catalog as it was. A catalog in older formats is recorded again,
        // to move it on.
        let recorded = files.catalog.formats_behind() == 0 && files.catalog.last().is_some_and(|last| image.recorded_in(&last));
        if !recorded {
            files.catalog.record(&image.encode()?, self.compact_after())?;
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
