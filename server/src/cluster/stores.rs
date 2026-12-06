//! \[EXTENSION\] A page node's ranges kept in stores apart (RULES.md
//! D3762). A page node keeps every range in the one target CLUSTER.STORE
//! names, so one credential of that store reads every range it keeps.
//! CLUSTER.RANGE_STORES names other targets, each keeping the set of
//! ranges named before it, as `1,2=dir:/mnt/a; 3=dir:/mnt/b`, so ranges of
//! different owners are kept in stores each reached by a credential of
//! its own. A range it names in no set is kept in CLUSTER.STORE.
//!
//! The node sees one target, `RangeStores`, which sends each object to
//! the store of the range whose space it is in. Every object of a range's
//! database is in its space (`pages::range_path`), or in the space it is
//! seeded at before it is renamed into its own (`pages::seeding_path`), so
//! each range's objects are all in its own store and none in another's. A
//! list whose prefix lies within one range's space asks that range's
//! store alone, and any other asks every store and keeps of each only the
//! objects it keeps.
//!
//! A range named twice, a set naming no range, and a location named twice
//! or the same as CLUSTER.STORE's are refused, as two sets in one store
//! would share its credential.
//!
//! The setting is taken again as the node runs, as SIGHUP takes it from
//! the configuration file, and the page node reads it at each tick of
//! each range (RULES.md D3763). A range is placed as one of its objects is
//! first named, in the store the setting then names, so a range the node
//! opens after the change is kept where the setting now says. A change
//! that would move a range placed, or one whose store holds objects of it
//! already, is refused whole, told once in the event log, and every range
//! stays where it was. A range moves only with the node stopped.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

use turborel::backup::BackupTarget;
use turborel::db::Database;
use turborel::diagnostics::Event;
use turborel::disk::store::space_name;
use turborel::error::{Code, Result, SqlError};

use super::pages::{owning_path, range_path, seeding_path, store_of};
use crate::settings;
use crate::settings::cluster::RANGE_STORES;

/// Opens the store a location names.
type Opener<'a> = &'a dyn Fn(&str) -> Result<Arc<dyn BackupTarget>>;

/// \[EXTENSION\] What parts the sets of CLUSTER.RANGE_STORES.
pub const SETS: char = ';';
/// \[EXTENSION\] What parts a set's ranges from its store's location.
pub const KEPT_IN: char = '=';
/// \[EXTENSION\] What parts a set's ranges.
pub const RANGES: char = ',';
/// What the space of each range begins with, its number after
/// (`pages::range_path`).
const RANGE_SPACE: &str = "turborel/range";

/// An error of the node's settings (SQLCODE -910).
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3762: {why}"))
}

/// An error of a change of CLUSTER.RANGE_STORES as the node runs
/// (SQLCODE -910).
fn unmoved(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3763: {why}"))
}

/// \[EXTENSION\] The sets CLUSTER.RANGE_STORES names, `text`, each its
/// ranges and its store's location, none named apart from `default`,
/// CLUSTER.STORE's location.
///
/// # Errors
///
/// SQLCODE -910 if a set is malformed or names no range, a range is named
/// twice or is no number from 1, or a location is named twice or is
/// `default`.
pub fn sets(text: &str, default: &str) -> Result<Vec<(Vec<u64>, String)>> {
    let mut sets: Vec<(Vec<u64>, String)> = Vec::new();
    for set in text.split(SETS).map(str::trim).filter(|s| !s.is_empty()) {
        let (ranges, location) = set.split_once(KEPT_IN).ok_or_else(|| refused(&format!("{set} names no store, as RANGES=LOCATION")))?;
        let location = location.trim();
        if location.is_empty() {
            return Err(refused(&format!("{set} names no store")));
        }
        if location == default.trim() || sets.iter().any(|(_, l)| l == location) {
            return Err(refused(&format!("{location} is named for two sets of ranges, which would share its credential")));
        }
        let mut named = Vec::new();
        for part in ranges.split(RANGES).map(str::trim).filter(|p| !p.is_empty()) {
            let range = part.parse::<u64>().ok().filter(|r| *r > 0).ok_or_else(|| refused(&format!("{part} is not a range")))?;
            if named.contains(&range) || sets.iter().any(|(r, _)| r.contains(&range)) {
                return Err(refused(&format!("range {range} is named for two stores")));
            }
            named.push(range);
        }
        if named.is_empty() {
            return Err(refused(&format!("{set} names no range")));
        }
        sets.push((named, location.to_owned()));
    }
    Ok(sets)
}

/// \[EXTENSION\] The store of a page node kept in `dir`, of `db`'s
/// settings: CLUSTER.STORE's target, `locations.0`, with the sets
/// CLUSTER.RANGE_STORES, `locations.1`, names kept apart, each in its own.
///
/// # Errors
///
/// As `sets`; as a target is opened or made.
pub fn of(db: &Database, dir: &Path, (default, apart): (&str, &str)) -> Result<Arc<RangeStores>> {
    let stores = RangeStores::new(store_of(db, dir, default)?, default);
    stores.retaken(apart, |location| db.open_target(location))?;
    Ok(Arc::new(stores))
}

/// Each upload begun, by its handle here: its store, none the default,
/// and its handle there.
type Uploads = BTreeMap<u64, (Option<usize>, u64)>;

/// Where each range is kept, as CLUSTER.RANGE_STORES last said.
#[derive(Default)]
struct Plan {
    /// The text it is of.
    text: String,
    /// The text last refused, told once.
    refused: Option<String>,
    /// Each store apart opened, with its location. One is kept while the
    /// node runs, so an upload's index stays its store's.
    stores: Vec<(String, Arc<dyn BackupTarget>)>,
    /// The store of each range a set names, by its index in `stores`.
    sets: BTreeMap<u64, usize>,
    /// Each range placed, its store fixed: none the default.
    placed: BTreeMap<u64, Option<usize>>,
}

impl Plan {
    /// The store, none the default, the plan names for `range`.
    fn named(&self, range: u64) -> Option<usize> {
        self.sets.get(&range).copied()
    }
}

/// \[EXTENSION\] A target that keeps each range's objects in its range's
/// store, and every other object in its default store. A range is placed
/// as one of its objects is first named, in the store CLUSTER.RANGE_STORES
/// then names, and stays in it while the node runs (RULES.md D3763).
pub struct RangeStores {
    default: Arc<dyn BackupTarget>,
    /// CLUSTER.STORE's location, which no set may name.
    location: String,
    plan: RwLock<Plan>,
    uploads: Mutex<Uploads>,
    next: AtomicU64,
}

impl RangeStores {
    /// \[EXTENSION\] Over `default`, of CLUSTER.STORE's `location`,
    /// keeping no range apart until `retaken`.
    pub fn new(default: Arc<dyn BackupTarget>, location: &str) -> RangeStores {
        RangeStores {
            default,
            location: location.trim().to_owned(),
            plan: RwLock::default(),
            uploads: Mutex::default(),
            next: AtomicU64::new(1),
        }
    }

    /// \[EXTENSION\] Takes CLUSTER.RANGE_STORES of `db` again, as a page
    /// node does at each tick of each range, so a set changed as the node
    /// runs keeps each range not yet placed (RULES.md D3763). A change
    /// refused is told through `db` once, and the stores stay as they were.
    pub fn retake(&self, db: &Database) {
        if let Err(e) = self.retaken(&settings::text(db, RANGE_STORES), |location| db.open_target(location)) {
            db.tell(&Event::Failed(e));
        }
    }

    /// \[EXTENSION\] Takes `text`, the sets CLUSTER.RANGE_STORES names,
    /// each store new to it opened by `open`, and says whether it changed
    /// where a range not yet placed is kept. A text it holds already, or
    /// refused last, changes nothing.
    ///
    /// # Errors
    ///
    /// As `sets`; as a store is opened; SQLCODE -910 if it would move a
    /// range placed, kept in one store already, to another. Each leaves
    /// the stores as they were.
    pub fn retaken(&self, text: &str, open: impl Fn(&str) -> Result<Arc<dyn BackupTarget>>) -> Result<bool> {
        {
            let plan = self.read_plan()?;
            if plan.text == text || plan.refused.as_deref() == Some(text) {
                return Ok(false);
            }
        }
        let mut plan = self.write_plan()?;
        let changed = Self::replanned(&mut plan, text, &self.location, (&self.default, &open));
        if changed.is_err() {
            plan.refused = Some(text.to_owned());
        }
        changed
    }

    /// `plan` made of `text`, as `retaken` says, `location` CLUSTER.STORE's.
    fn replanned(plan: &mut Plan, text: &str, location: &str, (default, open): (&Arc<dyn BackupTarget>, Opener<'_>)) -> Result<bool> {
        let named = sets(text, location)?;
        let wanted: BTreeMap<u64, &str> = named.iter().flat_map(|(ranges, at)| ranges.iter().map(move |r| (*r, at.as_str()))).collect();
        let located = |index: Option<usize>| index.and_then(|i| plan.stores.get(i)).map_or(location, |(l, _)| l.as_str());
        let mut ranges: Vec<u64> = plan.sets.keys().chain(wanted.keys()).copied().collect();
        ranges.sort_unstable();
        ranges.dedup();
        let mut anew = Vec::new();
        for range in ranges {
            let (was, now) = (plan.placed.get(&range).copied().unwrap_or_else(|| plan.named(range)), wanted.get(&range).copied());
            let (from, to) = (located(was), now.unwrap_or(location));
            if from == to {
                continue;
            }
            let store = was.and_then(|i| plan.stores.get(i)).map_or(default, |(_, s)| s);
            if plan.placed.contains_key(&range) || !store.list(&format!("{}/", space_name(&range_path(range))))?.is_empty() {
                let shown = |l: &str| if l.is_empty() { "the node's own store".to_owned() } else { l.to_owned() };
                return Err(unmoved(&format!(
                    "range {range} is kept in {} already, so CLUSTER.RANGE_STORES cannot move it to {}; the stores stay as they were, and a range is moved only with the node stopped",
                    shown(from),
                    shown(to)
                )));
            }
            anew.push(range);
        }
        let mut sets = BTreeMap::new();
        for (set, at) in &named {
            let index = if let Some(index) = plan.stores.iter().position(|(l, _)| l == at) {
                index
            } else {
                plan.stores.push((at.clone(), open(at)?));
                plan.stores.len().saturating_sub(1)
            };
            sets.extend(set.iter().map(|r| (*r, index)));
        }
        plan.sets = sets;
        text.clone_into(&mut plan.text);
        plan.refused = None;
        Ok(!anew.is_empty())
    }

    /// \[EXTENSION\] Whether ranges `a` and `b` are kept in one store,
    /// each where it is placed or, not yet placed, where the plan would
    /// place it, which places neither. A copy of a range is made only as a
    /// range kept with it, as its files are the parent's objects (RULES.md
    /// D3739).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the plan was left by a panic.
    pub fn together(&self, a: u64, b: u64) -> Result<bool> {
        let plan = self.read_plan()?;
        let kept = |range: u64| plan.placed.get(&range).copied().unwrap_or_else(|| plan.named(range));
        Ok(kept(a) == kept(b))
    }

    /// Its plan, read.
    fn read_plan(&self) -> Result<RwLockReadGuard<'_, Plan>> {
        // A thread that panicked holding it left it as it was.
        self.plan.read().map_err(|_| unmoved("the stores' plan was left by a panic"))
    }

    /// Its plan, to change.
    fn write_plan(&self) -> Result<RwLockWriteGuard<'_, Plan>> {
        self.plan.write().map_err(|_| unmoved("the stores' plan was left by a panic"))
    }

    /// The store, none the default, that keeps the object `name`: that of
    /// the range whose space it is in, placed as the plan says if it is
    /// not yet.
    fn keeper(&self, name: &str) -> Result<Option<usize>> {
        let Some(range) = range_of(name) else { return Ok(None) };
        let placed = self.read_plan()?.placed.get(&range).copied();
        if let Some(placed) = placed {
            return Ok(placed);
        }
        let mut plan = self.write_plan()?;
        let named = plan.named(range);
        Ok(*plan.placed.entry(range).or_insert(named))
    }

    /// The store `keeper` names.
    fn store(&self, keeper: Option<usize>) -> Result<Arc<dyn BackupTarget>> {
        match keeper {
            None => Ok(Arc::clone(&self.default)),
            Some(index) => {
                self.read_plan()?.stores.get(index).map(|(_, s)| Arc::clone(s)).ok_or_else(|| refused("a range's store is not kept"))
            }
        }
    }

    /// Its uploads, held.
    fn uploads(&self) -> Result<MutexGuard<'_, Uploads>> {
        // A thread that panicked holding them left them as they were.
        self.uploads.lock().map_err(|_| SqlError::new(Code::Api, "[EXTENSION] RULES.md D3762: the stores' uploads were left by a panic"))
    }

    /// The store and its handle of upload `upload`.
    fn upload(&self, upload: u64) -> Result<(Option<usize>, u64)> {
        self.uploads()?.get(&upload).copied().ok_or_else(|| refused(&format!("no upload {upload}")))
    }
}

/// The range whose space the object `name` is in, if it is in one's: the
/// space `turborel/rangeN`, or the space it is seeded at
/// (`pages::seeding_path`), or the object naming the owner of a copy as
/// it (`pages::owning_path`), then the end or a slash. A seed is kept in
/// its range's store, so it reads and writes no other store, and its
/// rename into the range's space stays within that store (RULES.md D3600,
/// D3762). The owner of a copy is kept there too, where every node making
/// the range in that store finds it (RULES.md D4082).
fn range_of(name: &str) -> Option<u64> {
    let first = name.strip_prefix(RANGE_SPACE)?.split('/').next()?;
    let range = first.split(|c: char| !c.is_ascii_digit()).next()?.parse::<u64>().ok()?;
    let space = format!("{RANGE_SPACE}{first}");
    [range_path(range), seeding_path(range), owning_path(range)].iter().any(|path| space_name(path) == space).then_some(range)
}

impl BackupTarget for RangeStores {
    fn location(&self) -> String {
        self.default.location()
    }
    fn begin(&self, name: &str) -> Result<u64> {
        let keeper = self.keeper(name)?;
        let theirs = self.store(keeper)?.begin(name)?;
        let upload = self.next.fetch_add(1, Ordering::Relaxed);
        self.uploads()?.insert(upload, (keeper, theirs));
        Ok(upload)
    }
    fn write(&self, upload: u64, bytes: &[u8]) -> Result<()> {
        let (keeper, theirs) = self.upload(upload)?;
        self.store(keeper)?.write(theirs, bytes)
    }
    fn finish(&self, upload: u64) -> Result<()> {
        let (keeper, theirs) = self.upload(upload)?;
        self.store(keeper)?.finish(theirs)?;
        self.uploads()?.remove(&upload);
        Ok(())
    }
    fn abandon(&self, upload: u64) -> Result<()> {
        let (keeper, theirs) = self.upload(upload)?;
        self.uploads()?.remove(&upload);
        self.store(keeper)?.abandon(theirs)
    }
    fn read(&self, name: &str, offset: u64, max: u32) -> Result<Vec<u8>> {
        self.store(self.keeper(name)?)?.read(name, offset, max)
    }
    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        // A prefix within a range's space past its slash names objects of
        // that range alone.
        let within = |range: &u64| prefix.strip_prefix(&space_name(&range_path(*range))).is_some_and(|rest| rest.starts_with('/'));
        if range_of(prefix).is_some_and(|range| within(&range)) {
            return self.store(self.keeper(prefix)?)?.list(prefix);
        }
        let count = self.read_plan()?.stores.len();
        let mut names = Vec::new();
        for keeper in std::iter::once(None).chain((0..count).map(Some)) {
            for name in self.store(keeper)?.list(prefix)? {
                if self.keeper(&name)? == keeper {
                    names.push(name);
                }
            }
        }
        names.sort_unstable();
        Ok(names)
    }
    fn remove(&self, name: &str) -> Result<()> {
        self.store(self.keeper(name)?)?.remove(name)
    }
    fn size(&self, name: &str) -> Result<u64> {
        self.store(self.keeper(name)?)?.size(name)
    }
    fn remove_emptied(&self, within: &str) -> Result<()> {
        self.store(self.keeper(within)?)?.remove_emptied(within)
    }
    fn admits_copy(&self) -> Result<()> {
        let apart: Vec<Arc<dyn BackupTarget>> = self.read_plan()?.stores.iter().map(|(_, s)| Arc::clone(s)).collect();
        apart.iter().try_for_each(|store| store.admits_copy())?;
        self.default.admits_copy()
    }
}

#[cfg(test)]
mod tests;
