//! \[EXTENSION\] A compute node's range restored in place (RULES.md D3750,
//! D3753). ALTER RANGE on the node asks its restorer (`RangeRestorer`),
//! which asks the page node keeping the range by RESTORE and waits for its
//! answer. The page node claims the range's log as it begins, which fences
//! the node, so its sessions commit nothing meanwhile.
//!
//! Once the page node answered, the node is still the writer only if the
//! claim in force is its own, as a restore refused before the page node
//! claimed leaves it. Otherwise, the range restored, it joins the range
//! again as it was made (`rejoin`). A restore refused after the claim, or
//! whose answer was lost, leaves the joining to its watch. To join, it is
//! deposed, pins the newest checkpoint, which no page node answers until
//! the restored range is open, claims the range again, and opens its
//! database again in place over a store of that checkpoint
//! (`Database::reopen_over`), follows the log through its claim and is
//! promoted. Opened again, the database ends its service, so every
//! session of the node is refused from then on with SQLCODE -919
//! (SQLSTATE 08006), and any transaction it had open is rolled back, as a
//! lost connection's is [ISO/IEC 9075-2:2023 §4.43.5]. ALTER RANGE itself
//! still gives its answer, and the session that ran it is refused from its
//! next statement on.
//!
//! A node whose claim another took with no address, as a page node claims
//! a range it restores, joins the range again the same way at its watch,
//! as it does after a restore asked elsewhere or finished as the page node
//! started again, rather than stopping as a node fenced by a writer does.

use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError, Weak};

use turborel::backup::seed::RecoveryTarget;
use turborel::db::backup::{CopyReport, RangeRestorer};
use turborel::db::{Database, Standby};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::disk::store::{StoreFileSystem, StoreOptions};
use turborel::error::Result;

use super::super::pages_target::PagesTarget;
use super::{Phase, Writer, patiently, refused};

/// \[EXTENSION\] The restorer of a compute node's range, as its database
/// asks it (RULES.md D3750).
struct Restorer(Weak<Writer>);

impl RangeRestorer for Restorer {
    fn restore(&self, range: u64, target: &RecoveryTarget) -> Result<CopyReport> {
        let writer = self.0.upgrade().ok_or_else(|| refused("the compute node stopped"))?;
        writer.restore_in_place(range, target)
    }
}

/// \[EXTENSION\] Sets `writer`'s restorer of its range on `db`.
///
/// # Errors
///
/// As `Database::set_range_restorer`.
pub(in crate::cluster) fn restorer_of(db: &Database, writer: &Arc<Writer>) -> Result<()> {
    db.set_range_restorer(Some(Arc::new(Restorer(Arc::downgrade(writer)))))
}

impl Writer {
    /// Restores range `range`, the node's own, in place as of `target`, as
    /// the module says.
    fn restore_in_place(&self, range: u64, target: &RecoveryTarget) -> Result<CopyReport> {
        let group = self.log.client().group();
        if range != group {
            return Err(refused(&format!("range {range} is restored by its own compute node, and this one writes range {group}")));
        }
        let store = self.target().ok_or_else(|| refused("the node has no store over its page nodes yet"))?;
        self.restoring.store(true, Ordering::Release);
        self.entered(Phase::Restoring);
        let asked = store.restore_range(target);
        let own = self.log.client().status().is_ok_and(|status| status.nonce == self.nonce);
        // A restore refused once decided, or whose answer was lost, is
        // finished by the page node later, and the watch joins it then.
        let joined = match (&asked, own) {
            (_, true) => Ok(()),
            (Ok(_), false) => self.rejoin(),
            (Err(e), false) => Err(e.clone()),
        };
        match joined {
            Ok(()) => {
                self.serving.store(true, Ordering::Release);
                self.entered(Phase::Serving);
            }
            Err(e) => {
                // The watch tries again.
                self.serving.store(false, Ordering::Release);
                self.entered(Phase::Waiting);
                self.db.tell(&turborel::diagnostics::Event::Failed(e));
            }
        }
        self.restoring.store(false, Ordering::Release);
        asked
    }

    /// Joins the range again from its newest checkpoint, as the module
    /// says, and serves.
    ///
    /// # Errors
    ///
    /// As no page node answers a pin or the log nodes a claim within the
    /// node's patience, or the database fails to open or follow.
    pub(super) fn rejoin(&self) -> Result<()> {
        self.serving.store(false, Ordering::Release);
        let (clock, patience, tick) = &self.timing;
        let group = self.log.client().group();
        let current = self.target().ok_or_else(|| refused("the node has no store over its page nodes yet"))?;
        Standby::depose(&self.db)?;
        self.log.forget();
        let (manifest, through) = patiently(&**clock, (*patience, *tick), || PagesTarget::pin(group, current.pages()))?;
        let target = Arc::new(current.again(manifest));
        let local: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
        let options = StoreOptions { cache_bytes: self.cache_bytes, local, budget: None };
        let fs: Arc<dyn FileSystem> = Arc::new(StoreFileSystem::new(Arc::<PagesTarget>::clone(&target), options)?);
        patiently(&**clock, (*patience, *tick), || self.log.claim(self.nonce, &self.address))?;
        let holds = self.db.reopen_over(&fs)?;
        *self.pages.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(target);
        self.pages.1.store(through, Ordering::Release);
        self.serve_from(holds)
    }

    /// Its store over the page nodes, once made.
    pub(super) fn target(&self) -> Option<Arc<PagesTarget>> {
        self.pages.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}
