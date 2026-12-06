//! \[EXTENSION\] The watch of a node of several ranges (RULES.md D4123,
//! D4124). Every tick it brings the ranges it writes or serves to what
//! CLUSTER.RANGES says now, as SET DATABASE on the node's own database or
//! SIGHUP from its configuration file sets it.
//!
//! - A range no longer named is let go. It is served no more, its
//!   connections ended, its node stopped and its database closed. Its
//!   claim stays in force, so the writer started in its place fences
//!   nothing of this node's but that claim.
//! - A range whose database the server no longer serves, as its node
//!   stopped once another writer fenced it or the range was dropped
//!   (RULES.md D3605, D3743), is let go too, and kept out while it is
//!   named. Taking it again would fence the writer that took it. Once the
//!   setting stops naming it, a later naming takes it anew.
//! - A range named and neither held nor kept out is made, opened and
//!   served, as one named at the start is. One that fails is told on the
//!   node's database and tried again at the next tick.
//!
//! The ranges are taken one at a time, so an opening that waits for the
//! log or page nodes holds back the next change by its wait. The others
//! are served throughout, as each is a database of its own.

use std::sync::PoisonError;
use std::sync::atomic::{AtomicBool, Ordering};

use turborel::db::Database;
use turborel::diagnostics::Event;

use super::super::kept_ranges;
use super::{Ranged, closed, given, range_database};

impl Ranged {
    /// Brings the ranges to the setting every tick until `stopping`.
    pub(super) fn watch(&self, stopping: &AtomicBool) {
        while !stopping.load(Ordering::Acquire) {
            std::thread::sleep(self.tick);
            if stopping.load(Ordering::Acquire) {
                return;
            }
            self.reconcile();
        }
    }

    /// Brings the ranges to what CLUSTER.RANGES says now, as the module
    /// says. A setting that cannot be read changes nothing, and is told.
    pub(super) fn reconcile(&self) {
        let Some(databases) = self.databases.get() else { return };
        let _alone = self.reconciling.lock().unwrap_or_else(PoisonError::into_inner);
        let named = match kept_ranges(&self.home) {
            Ok(named) => named,
            Err(e) => return self.home.tell(&Event::Failed(e)),
        };
        let served = databases.names();
        let held: Vec<u64> = self.held.lock().unwrap_or_else(PoisonError::into_inner).keys().copied().collect();
        for range in held {
            if !named.contains(&range) {
                self.let_go(range);
            } else if !served.contains(&range_database(range)) {
                self.reaped(range);
            }
        }
        self.stopped.lock().unwrap_or_else(PoisonError::into_inner).retain(|range, _| named.contains(range));
        self.given_again();
        for range in named {
            if self.is_taken(range) {
                continue;
            }
            if let Err(e) = self.open(range).and_then(|()| self.serve_range(range)) {
                // One opened and not served is let go whole, to be taken
                // again at the next tick.
                self.let_go(range);
                self.home.tell(&Event::Failed(e));
            }
        }
    }

    /// Gives each range held the node's settings as they are now, so one
    /// set or taken out since reaches it (RULES.md D4125). A value refused
    /// is told, and the others given.
    fn given_again(&self) {
        let held: Vec<Database> = self.held.lock().unwrap_or_else(PoisonError::into_inner).values().map(|h| h.db.clone()).collect();
        for db in held {
            if let Err(e) = given(&self.home, &db) {
                self.home.tell(&Event::Failed(e));
            }
        }
    }

    /// Whether range `range` is held, or kept out as its node stopped.
    fn is_taken(&self, range: u64) -> bool {
        self.held.lock().unwrap_or_else(PoisonError::into_inner).contains_key(&range)
            || self.stopped.lock().unwrap_or_else(PoisonError::into_inner).contains_key(&range)
    }

    /// Lets go range `range`, whose database the server failed as its node
    /// stopped, and keeps it out, shown as it stopped.
    fn reaped(&self, range: u64) {
        let gone = self.held.lock().unwrap_or_else(PoisonError::into_inner).remove(&range);
        let Some(gone) = gone else { return };
        gone.node.stop();
        self.maker.closed(range, &gone.db);
        closed(&gone.db);
        self.stopped.lock().unwrap_or_else(PoisonError::into_inner).insert(range, gone);
    }
}
