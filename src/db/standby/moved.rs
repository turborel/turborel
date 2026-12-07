//! \[EXTENSION\] A following database opened again in place over another
//! file system (RULES.md D3753). A cluster's compute node and follower
//! keep no file: each reads its range's files from the page node as of the
//! checkpoint it pinned, under its own writes in memory. Once the range is
//! restored in place, that checkpoint and those writes are of a range that
//! no longer is, so the node pins the restored range's newest checkpoint
//! and opens the database again over a file system of it.
//!
//! It is opened as `Standby::reopen` opens it (`standby/reopen.rs`): the
//! same handle, its jobs, settings and sinks kept, its service ended and
//! another begun, so every session of the earlier service is refused from
//! then on (SQLCODE -919, SQLSTATE 08006) and its transaction is rolled
//! back with it [ISO/IEC 9075-2:2023 §4.43.5]. Its first opening is
//! replaced by one over the new file system, of the same directory and
//! options, so every later opening in place is over it too. It is held
//! deposed until it is open, so a try that fails part way is tried again.
//! A node that writes the range once promoted opens it so, and its service
//! stays being opened until the promotion (RULES.md D4210).

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::super::Database;
use super::super::files::Mode;
use super::Opening;
use crate::disk::io::FileSystem;
use crate::error::Result;
use crate::files::FileManager;
use crate::log::Lsn;
use crate::txn::Held;

impl Database {
    /// \[EXTENSION\] Opens it again in place, deposed or following, from
    /// its directory in `fs`, another file system that every later opening
    /// in place is over, as the module says (RULES.md D3753). Returns
    /// through where it then holds the log.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it was never opened from its files, or serves; as
    /// `Database::open_following`. A try that fails leaves it deposed, to
    /// be tried again.
    pub fn reopen_over(&self, fs: &Arc<dyn FileSystem>) -> Result<Lsn> {
        let holds = self.reopen_over_to_write(fs)?;
        self.service_opened();
        Ok(holds)
    }

    /// \[EXTENSION\] Opens it again in place over `fs` as `reopen_over`
    /// does, for a node that writes it once it is promoted, so it is still
    /// being opened until `Standby::promote` ends that (RULES.md D4210).
    /// Meanwhile a login and a statement are refused with SQLCODE -919
    /// (SQLSTATE 08T02), and the client connects again, so no change is
    /// refused as by a database that follows another writer's log while
    /// the node is about to write. Returns through where it then holds
    /// the log.
    ///
    /// # Errors
    ///
    /// As `reopen_over`.
    pub fn reopen_over_to_write(&self, fs: &Arc<dyn FileSystem>) -> Result<Lsn> {
        let opening = self.first_opening("is opened again")?;
        self.end_service(&opening, "it is opened again over another file system")?;
        // Held so until it is open, so a try that fails is tried again.
        self.snapshot()?.tx.hold(Some(Held::Deposed));
        let managed = self.managed_over(fs, &opening.dir)?;
        let moved = Opening::first(Arc::clone(&managed), opening.dir.clone(), opening.options.clone(), Arc::clone(&opening.state));
        moved.opened.store(true, Ordering::Release);
        self.replace_opening(moved)?;
        self.open_managed(&managed, &opening.dir, &opening.options, Mode::Follow)?;
        let holds = self.follow_committed()?;
        self.stay_retired()?;
        Ok(holds)
    }

    /// The database's file manager over `fs`, its files of `dir` counted
    /// and registered with those of the state it was first opened with.
    fn managed_over(&self, fs: &Arc<dyn FileSystem>, dir: &Path) -> Result<Arc<dyn FileSystem>> {
        let registry = Arc::clone(&self.snapshot()?.files);
        registry.telling(self.events());
        registry.count_in(fs, dir);
        Ok(Arc::new(FileManager::over(Arc::clone(fs), registry)))
    }
}
