//! \[EXTENSION\] The ranges a page node keeps, changed while it runs
//! (RULES.md D3602, D3603). This is the interface by which ranges are
//! added and dropped live.
//!
//! - `keep` takes a range on. It gets a thread of its own, and is made,
//!   seeded if its seed says and it is new, and opened, as a range named
//!   at the start is. A range kept already is left as it is.
//! - `let_go` stops keeping a range. Its thread ends and its database is
//!   closed. Its pages stay in the store and its log on the log nodes, so
//!   this node or another keeps it again later from where it was.
//! - `drop_range` lets a range go and then removes it, its space and any
//!   seed of it cut short from the store with the directories a `dir:`
//!   store kept them in, then its group from every log node. Every step
//!   is done again harmlessly, so a drop not answered by every log node
//!   is asked again, and once whole it is asked no more while the node
//!   runs.
//!
//! `reconcile` brings the ranges kept to what the node's settings say,
//! CLUSTER.RANGES kept and CLUSTER.DROP_RANGES dropped. The node's watch
//! calls it within a tick of a change of either, as SIGHUP sets them from
//! the configuration file, and again at each tick until every drop is
//! whole. A drop begun is recorded first and done whole, its range named
//! or not (`drops.rs`). At each tick after, the watch empties the seed
//! settings once their seed is done (`emptied.rs`, RULES.md D3980), and
//! CLUSTER.DROP_RANGES once its drop is (RULES.md D3981). A range taken
//! on or let go by a call stays so until the settings change, as the
//! watch acts on a change, not on what it finds.

use std::collections::BTreeSet;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use turborel::db::Database;
use turborel::disk::io::FileSystem;
use turborel::disk::store::space_name;
use turborel::error::{Code, Result, SqlError};

use super::super::client::LogClient;
use super::{PageNode, Range, RangeSeed, range_path, seeding_path};
use crate::settings;
use crate::settings::cluster::{DROP_RANGES, RANGES};

/// \[EXTENSION\] What makes the client of a range's group, by its number.
pub type Clients = Arc<dyn Fn(u64) -> Arc<LogClient> + Send + Sync>;

/// \[EXTENSION\] What a page node is doing with a range it keeps, as a
/// view of the cluster's ranges shows it (RULES.md D3607).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeState {
    /// Being made or opened, or failing to be, as `PageNode::failure`
    /// says; tried again.
    Opening,
    /// Being seeded from a backup and the archive.
    Seeding,
    /// Open, followed and served.
    Kept,
}

impl RangeState {
    /// \[EXTENSION\] Its name, as a view shows it: OPENING, SEEDING or
    /// KEPT.
    pub fn name(self) -> &'static str {
        match self {
            RangeState::Opening => "OPENING",
            RangeState::Seeding => "SEEDING",
            RangeState::Kept => "KEPT",
        }
    }
}

/// An error of the ranges' settings.
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3602: {why}"))
}

impl PageNode {
    /// \[EXTENSION\] Has `clients` make the client of each range taken on
    /// by number, as `keep` and `reconcile` need. The first given holds.
    pub fn set_clients(&self, clients: Clients) {
        // A second is refused, the first kept, as the node's log nodes are
        // fixed while it runs.
        let _first = self.ranges.clients.set(clients);
    }

    /// \[EXTENSION\] Takes on `range`, seeded as `seed` says if it is made
    /// new, its client made as `set_clients` said, as the module says.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if no clients were given; as a thread cannot be made.
    pub fn keep(&self, db: &Database, range: u64, seed: Option<RangeSeed>) -> Result<()> {
        let clients = self.ranges.clients.get().ok_or_else(|| refused("the page node makes no client of a range"))?;
        self.keep_over(db, range, clients(range), seed)
    }

    /// \[EXTENSION\] Takes on `range` as `keep` does, followed through
    /// `client`, as a simulator gives it. Its failures are told through
    /// `db`.
    ///
    /// # Errors
    ///
    /// As a thread cannot be made.
    pub fn keep_over(&self, db: &Database, range: u64, client: Arc<LogClient>, seed: Option<RangeSeed>) -> Result<()> {
        let taken = {
            let mut kept = self.ranges.kept.lock().unwrap_or_else(PoisonError::into_inner);
            if kept.contains_key(&range) {
                return Ok(());
            }
            let taken = Arc::new(Range::new(range, client, seed));
            kept.insert(range, Arc::clone(&taken));
            taken
        };
        self.ranges.dropped.lock().unwrap_or_else(PoisonError::into_inner).remove(&range);
        self.thread_for(db, &taken)
    }

    /// \[EXTENSION\] Takes `range` on again in place of the one kept, its
    /// seed kept, as a restore in place decided has its opening finish it
    /// (RULES.md D3752). The new one stands in the old one's place at once
    /// and is RESTORING until it opens, so the restore is shown whole
    /// (RULES.md D4101). The old one is let go as `let_go` does, before the
    /// new one's thread starts. One not kept is taken on as `keep` does.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if no clients were given; as a thread cannot be made.
    pub(super) fn renew(&self, db: &Database, range: u64) -> Result<()> {
        let clients = self.ranges.clients.get().ok_or_else(|| refused("the page node makes no client of a range"))?;
        let (old, fresh) = {
            let mut kept = self.ranges.kept.lock().unwrap_or_else(PoisonError::into_inner);
            let old = kept.get(&range).cloned();
            let fresh = Arc::new(Range::new(range, clients(range), old.as_ref().and_then(|o| o.seed.clone())));
            fresh.restoring.store(old.is_some(), Ordering::Release);
            kept.insert(range, Arc::clone(&fresh));
            (old, fresh)
        };
        if let Some(old) = old {
            self.ended(&old);
        }
        self.thread_for(db, &fresh)
    }

    /// \[EXTENSION\] Lets `range` go, as the module says. One not kept is
    /// let go already.
    pub fn let_go(&self, range: u64) {
        let Some(gone) = self.ranges.kept.lock().unwrap_or_else(PoisonError::into_inner).remove(&range) else { return };
        self.ended(&gone);
    }

    /// Ends `gone`, taken out of the ranges kept: its thread ends and its
    /// database is closed.
    fn ended(&self, gone: &Range) {
        gone.gone.store(true, Ordering::Release);
        let thread = {
            let mut threads = self.ranges.threads.lock().unwrap_or_else(PoisonError::into_inner);
            threads.iter().position(|(of, _)| *of == Some(gone.number)).map(|at| threads.swap_remove(at))
        };
        if let Some((_, thread)) = thread {
            // A thread that panicked has nothing more to stop.
            let _ended = thread.join();
        }
        gone.close();
    }

    /// \[EXTENSION\] Drops `range` as the module says, through a client
    /// made as `set_clients` said. Whether it is dropped whole.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if no clients were given; as `drop_over`.
    pub fn drop_range(&self, range: u64) -> Result<bool> {
        let clients = self.ranges.clients.get().ok_or_else(|| refused("the page node makes no client of a range"))?;
        self.drop_over(range, &clients(range))
    }

    /// \[EXTENSION\] Drops `range` as `drop_range` does, through `client`.
    /// Whether it is dropped whole, every log node having answered.
    ///
    /// # Errors
    ///
    /// As the store's objects cannot be removed; SQLCODE -919 if a log node
    /// refuses the drop.
    pub fn drop_over(&self, range: u64, client: &LogClient) -> Result<bool> {
        if self.ranges.dropped.lock().unwrap_or_else(PoisonError::into_inner).contains(&range) {
            return Ok(true);
        }
        // A range whose copies share its checkpoint is dropped after them,
        // as a database's copies are (RULES.md D3737).
        if let Some(open) = self.ranges.range(range).and_then(|kept| kept.open.get().map(|o| Arc::clone(&o.fs))) {
            let copies = open.versions().map(|v| v.copies(&range_path(range))).transpose()?.unwrap_or_default();
            if let Some((copy, _)) = copies.first() {
                return Err(SqlError::new(
                    Code::Api,
                    format!("[EXTENSION] RULES.md D3737: range {range} has a copy at {}, which is dropped first", copy.display()),
                ));
            }
        }
        self.let_go(range);
        let fs = self.ranges.store_fs()?;
        // A copy of a range this node keeps lets go of its parent's pin as
        // it goes (RULES.md D3737).
        if let Some((dir, parent_fs)) = self.parent_keeping(&fs, range)?
            && let Some(versions) = parent_fs.versions()
            && fs.exists(&range_path(range))?
        {
            versions.drop_copy(&dir, &range_path(range))?;
        }
        for path in [range_path(range), seeding_path(range)] {
            if fs.exists(&path)? {
                fs.remove_tree(&path)?;
            }
            // A `dir:` store keeps the directories its objects were in,
            // which the drop removes too (RULES.md D4090).
            self.ranges.store.remove_emptied(&space_name(&path))?;
        }
        // A copy as the range left by a node gone for good is cleared with
        // it (RULES.md D4082).
        self.ranges.disown_copy(range)?;
        #[cfg(test)]
        super::drops::cut::here(range);
        let whole = client.drop_group()?;
        if whole {
            self.ranges.dropped.lock().unwrap_or_else(PoisonError::into_inner).insert(range);
        }
        Ok(whole)
    }

    /// The directory of the range `range` of `fs` is a copy of, and the
    /// file system it is open on here, if it is a copy and this node keeps
    /// its parent open.
    fn parent_keeping(&self, fs: &Arc<dyn FileSystem>, range: u64) -> Result<Option<(std::path::PathBuf, Arc<dyn FileSystem>)>> {
        let Some(versions) = fs.versions() else { return Ok(None) };
        let Some(of) = versions.copy_of(&range_path(range))? else { return Ok(None) };
        let parent = space_name(&of.descriptor.parent);
        let open =
            self.ranges.all().iter().filter_map(|r| r.open.get()).find(|o| o.spaces.first() == Some(&parent)).map(|o| Arc::clone(&o.fs));
        Ok(open.map(|parent_fs| (of.descriptor.parent, parent_fs)))
    }

    /// \[EXTENSION\] Each range kept, by number, and what the node is doing
    /// with it.
    pub fn states(&self) -> Vec<(u64, RangeState)> {
        let state = |range: &Arc<Range>| {
            if range.open.get().is_some() {
                RangeState::Kept
            } else if range.seeding.load(Ordering::Acquire) {
                RangeState::Seeding
            } else {
                RangeState::Opening
            }
        };
        self.ranges.all().iter().map(|range| (range.number, state(range))).collect()
    }

    /// \[EXTENSION\] Brings the ranges kept to what `db`'s settings say, as
    /// the module says: each of CLUSTER.RANGES kept, each of
    /// CLUSTER.DROP_RANGES dropped, with each of a drop begun and not done
    /// (RULES.md D3981), and every other let go. Nothing changes if the
    /// settings are wrong.
    ///
    /// Whether every range to drop is dropped whole.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a setting is malformed, the seed's among them
    /// (RULES.md D3608), or a range is both kept and dropped; as `keep`,
    /// `drop_range` and the drops' record.
    pub fn reconcile(&self, db: &Database) -> Result<bool> {
        let kept: BTreeSet<u64> = super::super::kept_ranges(db)?.into_iter().collect();
        let named: BTreeSet<u64> = super::super::dropped_ranges(db)?.into_iter().collect();
        let seed = super::super::seed_of(db)?;
        if let Some(both) = kept.intersection(&named).next() {
            return Err(refused(&format!("range {both} is named by CLUSTER.RANGES and CLUSTER.DROP_RANGES both, so neither is taken")));
        }
        if let Some(both) = kept.intersection(&self.ranges.drops_unfinished()?).next() {
            return Err(refused(&format!("range {both} is named by CLUSTER.RANGES while its drop is not done, so neither is taken")));
        }
        let dropped = self.ranges.drops_begin(named)?;
        let held: BTreeSet<u64> = self.ranges.all().iter().map(|range| range.number).collect();
        for range in held.difference(&kept) {
            self.let_go(*range);
        }
        {
            // A range is taken on under the lock a copy makes its range
            // under, so neither makes a range the other does (RULES.md
            // D4080).
            let _ordered = self.ranges.copying.lock().unwrap_or_else(PoisonError::into_inner);
            for range in kept.difference(&held) {
                self.keep(db, *range, seed.clone())?;
            }
        }
        let mut whole = true;
        for range in &dropped {
            whole &= self.drop_range(*range)?;
        }
        Ok(whole)
    }

    /// Starts the node's watch: every tick, until the node stops, it brings
    /// the ranges kept to what `db`'s settings say if they changed since it
    /// last did so whole, and tells a failure through `db` once until it
    /// changes.
    pub(super) fn watch(&self, db: &Database) -> Result<()> {
        let (node, telling) = (PageNode { ranges: Arc::clone(&self.ranges), hub: None }, db.clone());
        let tick = self.ranges.config.tick;
        // The ranges named as it starts are kept already, so only a drop
        // named then, or begun before and not done, is still to do. Taken
        // here, before any call may take on a range, so the watch never
        // lets one go that a call took on.
        let named = (settings::text(db, RANGES), settings::text(db, DROP_RANGES));
        let none_begun = self.ranges.drops_unfinished()?.is_empty();
        let done = Some(named).filter(|(_, dropped)| none_begun && dropped.trim().is_empty());
        // Through the thread manager's builder, labeled and given its stack
        // (RULES.md D55, R-SAFE-5).
        let thread = turborel::threads::builder("turborel-pages-watch".to_owned())
            .spawn(move || node.watching(&telling, tick, done))
            .map_err(|e| SqlError::new(Code::Io, format!("[EXTENSION] RULES.md D3602: no thread for the watch: {e}")))?;
        self.ranges.threads.lock().unwrap_or_else(PoisonError::into_inner).push((None, thread));
        Ok(())
    }

    /// The watch's work, as `watch` says. Once the ranges kept are what the
    /// settings say, it empties the seed settings if their seed is done
    /// (`emptied.rs`, RULES.md D3980), so every range made new in the
    /// same change is taken on under them first, and CLUSTER.DROP_RANGES
    /// if its drop is (`drops.rs`, RULES.md D3981).
    fn watching(&self, db: &Database, tick: Duration, mut done: Option<(String, String)>) {
        let mut told: Option<String> = None;
        while !self.ranges.stopping() {
            std::thread::sleep(tick);
            let named = (settings::text(db, RANGES), settings::text(db, DROP_RANGES));
            let reconciled = if done.as_ref() == Some(&named) { Ok(true) } else { self.reconcile(db) };
            if let Ok(true) = reconciled {
                done = Some(named);
            }
            let settled = reconciled.and_then(|_| self.ranges.settle_seed(db));
            let failed = settled.and_then(|()| self.ranges.settle_drops(db)).err();
            let now = failed.as_ref().map(ToString::to_string);
            if let Some(e) = failed.filter(|_| now != told) {
                db.tell(&turborel::diagnostics::Event::Failed(e));
            }
            told = now;
        }
    }
}
