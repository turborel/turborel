//! \[EXTENSION\] A compute node's range restored in place (RULES.md D3750,
//! D3753). ALTER RANGE on the node asks its restorer (`RangeRestorer`).
//! The restorer makes the restore's order (`roles/ordered.rs`) and claims
//! the range with no address and the nonce the order makes, which fences
//! the node itself, so its sessions commit nothing meanwhile. A claim that
//! fails, as one whose view ended before it committed, is asked again
//! within the node's patience (RULES.md D4311). It then asks
//! the page node keeping the range by RESTORE with the order, which the
//! page node claims the range by, and waits for its answer.
//!
//! A refusal the page node made before deciding the restore leaves the
//! range as it was, and so does a fence that failed, so the node claims it
//! again as its writer and serves on, its sessions kept, unless another
//! claimed the range meanwhile. Otherwise, once
//! the page node answered or refused, or the answer was lost, the node
//! joins the range again as it was made (`rejoin`). A restore decided and
//! not yet finished refuses the checkpoint it pins, so it joins once the
//! page node finished it, and a join that fails within its patience is
//! left to its watch. To join, it is
//! deposed, pins the newest checkpoint, which no page node answers until
//! the restored range is open, claims the range again, and opens its
//! database again in place over a store of that checkpoint
//! (`Database::reopen_over_to_write`), follows the log through its claim
//! and is promoted. Until then it is being opened, so a statement is
//! refused with SQLSTATE 08T02, as by any database opened again, and none
//! meets it following the log before it writes (RULES.md D4210). Opened
//! again, the database ends its service, so every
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
use super::super::roles::ordered;
use super::{Phase, Writer, patiently, refused};

/// \[EXTENSION\] The restorer of a compute node's range, as its database
/// asks it (RULES.md D3750).
struct Restorer(Weak<Writer>);

impl RangeRestorer for Restorer {
    fn restore(&self, range: u64, target: &RecoveryTarget) -> Result<CopyReport> {
        let writer = self.0.upgrade().ok_or_else(|| refused("the compute node stopped"))?;
        writer.restore_in_place(range, target)
    }

    fn written(&self) -> Option<u64> {
        self.0.upgrade().filter(|writer| writer.writes()).map(|writer| writer.log.client().group())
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
        let order = ordered::fresh()?;
        let nonce = ordered::nonce_of(group, &order);
        self.restoring.store(true, Ordering::Release);
        self.entered(Phase::Restoring);
        // [EXTENSION] RULES.md D4311. A claim whose view ended as it was
        // synced is in doubt, and asked again within the node's patience,
        // as the same claim made again fences as surely.
        let (clock, patience, tick) = &self.timing;
        let fence = patiently(&**clock, (*patience, *tick), || self.log.client().claim(nonce, ("", "")));
        let asked = fence.as_ref().map_err(Clone::clone).and_then(|_| store.restore_range(target, &order));
        // A refusal before anything was decided leaves the range as it was,
        // so it claims again and serves on, unless another claimed since.
        let untouched = match (&fence, &asked) {
            (Err(_), _) => true,
            (Ok(_), Err(e)) => e.msg.ends_with(ordered::UNCHANGED) && self.log.client().status().is_ok_and(|s| s.nonce == nonce),
            (Ok(_), Ok(_)) => false,
        };
        let joined = if untouched { self.log.claim(self.nonce, (&self.address, &self.link)).map(|_| ()) } else { self.rejoin() };
        match joined {
            Ok(()) => {
                self.serving.store(true, Ordering::Release);
                self.entered(Phase::Serving);
                self.tried.served();
            }
            Err(e) => {
                // The watch tries again.
                self.serving.store(false, Ordering::Release);
                self.failed(e);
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
        patiently(&**clock, (*patience, *tick), || self.log.claim(self.nonce, (&self.address, &self.link)))?;
        // [EXTENSION] RULES.md D4210. Being opened until it is promoted, so
        // a statement meanwhile is refused as by a database opened again,
        // never as by one that follows.
        let holds = self.db.reopen_over_to_write(&fs)?;
        *self.pages.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(target);
        self.pages.1.store(through, Ordering::Release);
        #[cfg(test)]
        held::point(group);
        self.serve_from(holds)
    }

    /// Its store over the page nodes, once made.
    pub(super) fn target(&self) -> Option<Arc<PagesTarget>> {
        self.pages.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

/// A join held once the database is opened again, before it follows the
/// log and is promoted, as a test holds it there (RULES.md D4210).
#[cfg(test)]
pub(crate) mod held {
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    use std::sync::mpsc::{Receiver, Sender, channel};

    /// A join's ends, the one told once it is held and the one that lets it
    /// go on.
    type Ends = (Sender<()>, Receiver<()>);

    /// The joins to hold, by their range.
    static HELD: Mutex<BTreeMap<u64, Ends>> = Mutex::new(BTreeMap::new());

    /// Holds the next join of range `range` there. Gives the end told once
    /// it is held, and the end that lets it go on, as by a send or a drop.
    pub(crate) fn hold(range: u64) -> (Receiver<()>, Sender<()>) {
        let (reached, at) = channel();
        let (go, gone) = channel();
        HELD.lock().unwrap().insert(range, (reached, gone));
        (at, go)
    }

    /// Holds the join of range `range` there, once, if it is to be held,
    /// until the test lets it go on.
    pub(super) fn point(range: u64) {
        let taken = HELD.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&range);
        if let Some((reached, gone)) = taken {
            // A test that stopped waiting dropped its ends, so the join
            // goes on.
            let _ = reached.send(());
            let _ = gone.recv();
        }
    }
}
