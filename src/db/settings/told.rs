//! What applying the settings tells the log and the files of the
//! database (`settings.rs`), the log's durability and the formats its
//! pages are written in.

use std::sync::Arc;

use super::super::Database;
use crate::error::Result;
use crate::settings;

impl Database {
    /// Tells its log, if it has one, LOG.DURABILITY (`Log::set_durability`).
    /// It reads a snapshot and holds no lock, as the log is a plug-in
    /// (R-ERR-4).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub(in crate::db) fn tell_durability(&self) -> Result<()> {
        let st = self.snapshot()?;
        if let Some(log) = &st.log {
            log.set_durability(settings::log_durability(&st.settings));
        }
        Ok(())
    }

    /// \[DESIGN\] Tells its files, if it is kept in a directory, the formats
    /// its settings say now (RULES.md D48). These are the pipeline
    /// STORAGE.ENCODINGS names and the checksum's key STORAGE.CHECKSUM_KEY
    /// names. The data file's pages, the log's next segment, the catalog's
    /// next file and the shadows' next side files take them from then on.
    /// If the data file's other pages are behind them, it asks for the
    /// sweep that writes them again (`db/rekey.rs`).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed, or the settings name an
    /// encoding or a key the files cannot take.
    pub(in crate::db) fn tell_formats(&self) -> Result<()> {
        let st = self.snapshot()?;
        let Some(files) = self.files()? else { return Ok(()) };
        let formats = st.layout(&st.settings)?.formats;
        files.set_formats(&formats)?;
        if let Some(log) = &st.log {
            log.set_formats(Arc::clone(&formats.hash), formats.pipeline.clone());
        }
        self.rekey_if_behind()
    }
}
