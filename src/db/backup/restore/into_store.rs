//! \[EXTENSION\] A restore into a store (RULES.md D3591). A database whose
//! files a store keeps is restored by `turboreld --restore` or
//! `Database::restore` with STORAGE.STORE naming the store, into the space
//! of the directory asked for. A store renames no object, so the database
//! is made in place rather than staged and moved. Its space is marked
//! first (`Versions::begin_restore`), so no opener takes it while it is
//! made, and claimed by the restore, which makes the backup's files and
//! catalog there. The restore then opens the database there, recovers it,
//! checkpoints it and closes it, as one into a directory does, and only
//! then is the mark removed. A restore that fails removes what it made. A
//! restore cut short by a crash leaves a space marked, which no opener
//! takes and the next restore into the directory removes before it
//! begins.

use std::sync::Arc;

use super::{RestoreOptions, RestoreReport};
use crate::db::Database;
use crate::disk::io::FileSystem;
use crate::disk::store::Versions;
use crate::error::Result;
use crate::log::MemoryLog;

/// \[DESIGN\] The lock, within the directory restored into, by which the
/// restore claims the directory's space to make the database's files
/// there. A store's lock claims the space of the lock's directory, whatever
/// its name (RULES.md D1534).
const CLAIM: &str = "restore";

impl Database {
    /// \[EXTENSION\] Restores into `options.dir` of the store `fs`, whose
    /// copies and checkpoints `versions` keeps, as the module says, its own
    /// records kept in memory if `keep` says (RULES.md D3600).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a database is at the directory; as `restore`.
    pub(super) fn restore_into_store(
        &self,
        options: &RestoreOptions,
        (fs, versions): (&Arc<dyn FileSystem>, &dyn Versions),
        keep: bool,
    ) -> Result<(RestoreReport, Option<Arc<MemoryLog>>)> {
        versions.begin_restore(&options.dir)?;
        let claim = fs.lock(&options.dir.join(CLAIM))?;
        let restored = self.restore_staged(options, fs, &options.dir, keep);
        // The database's own opening claimed the space after this claim,
        // which it took over, so letting it go lets go of nothing more.
        drop(claim);
        if restored.is_err() {
            // The failure is what is reported; what was made goes.
            let _ = self.close_made();
            let _ = fs.remove_tree(&options.dir);
        }
        let done = restored?;
        versions.end_restore(&options.dir)?;
        Ok(done)
    }
}
