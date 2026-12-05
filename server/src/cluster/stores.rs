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
//! database is in its space (`pages::range_path`), so each range's objects
//! are all in its own store and none in another's, and the page node needs
//! no other change. A list whose prefix lies within one range's space asks
//! that range's store alone, and any other asks every store and keeps of
//! each only the objects it keeps.
//!
//! A range named twice, a set naming no range, and a location named twice
//! or the same as CLUSTER.STORE's are refused, as two sets in one store
//! would share its credential.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use turborel::backup::BackupTarget;
use turborel::db::Database;
use turborel::disk::store::space_name;
use turborel::error::{Code, Result, SqlError};

use super::pages::{range_path, store_of};

/// \[EXTENSION\] What parts the sets of CLUSTER.RANGE_STORES.
pub const SETS: char = ';';
/// \[EXTENSION\] What parts a set's ranges from its store's location.
pub const KEPT_IN: char = '=';
/// \[EXTENSION\] What parts a set's ranges.
pub const RANGES: char = ',';

/// An error of the node's settings (SQLCODE -910).
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3762: {why}"))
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
pub fn of(db: &Database, dir: &Path, (default, apart): (&str, &str)) -> Result<Arc<dyn BackupTarget>> {
    let named = sets(apart, default)?;
    let store = store_of(db, dir, default)?;
    if named.is_empty() {
        return Ok(store);
    }
    let opened = named.into_iter().map(|(ranges, location)| Ok((ranges, db.open_target(&location)?))).collect::<Result<Vec<_>>>()?;
    Ok(Arc::new(RangeStores::new(store, opened)))
}

/// \[EXTENSION\] A target that keeps each range's objects in its range's
/// store, and every other object in its default store.
pub struct RangeStores {
    default: Arc<dyn BackupTarget>,
    apart: Vec<Arc<dyn BackupTarget>>,
    /// The space of each range kept apart, and the index of its store.
    spaces: Vec<(String, usize)>,
    /// Each upload begun, by its handle here: its store, none the
    /// default, and its handle there.
    uploads: Mutex<BTreeMap<u64, (Option<usize>, u64)>>,
    next: AtomicU64,
}

impl RangeStores {
    /// \[EXTENSION\] Over `default`, each of `apart` keeping its ranges.
    pub fn new(default: Arc<dyn BackupTarget>, apart: Vec<(Vec<u64>, Arc<dyn BackupTarget>)>) -> RangeStores {
        let mut spaces = Vec::new();
        let mut stores = Vec::new();
        for (index, (ranges, store)) in apart.into_iter().enumerate() {
            spaces.extend(ranges.into_iter().map(|r| (space_name(&range_path(r)), index)));
            stores.push(store);
        }
        RangeStores { default, apart: stores, spaces, uploads: Mutex::default(), next: AtomicU64::new(1) }
    }

    /// The store, none the default, that keeps the object `name`: that of
    /// the range kept apart whose space it is in, if one is.
    fn keeper(&self, name: &str) -> Option<usize> {
        let inside = |space: &str| name.strip_prefix(space).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
        self.spaces.iter().find(|(space, _)| inside(space)).map(|(_, index)| *index)
    }

    /// The store `keeper` names.
    fn store(&self, keeper: Option<usize>) -> Result<&Arc<dyn BackupTarget>> {
        match keeper {
            None => Ok(&self.default),
            Some(index) => self.apart.get(index).ok_or_else(|| refused("a range's store is not kept")),
        }
    }

    /// Its uploads, held.
    fn uploads(&self) -> Result<MutexGuard<'_, BTreeMap<u64, (Option<usize>, u64)>>> {
        // A thread that panicked holding them left them as they were.
        self.uploads.lock().map_err(|_| SqlError::new(Code::Api, "[EXTENSION] RULES.md D3762: the stores' uploads were left by a panic"))
    }

    /// The store and its handle of upload `upload`.
    fn upload(&self, upload: u64) -> Result<(Option<usize>, u64)> {
        self.uploads()?.get(&upload).copied().ok_or_else(|| refused(&format!("no upload {upload}")))
    }
}

impl BackupTarget for RangeStores {
    fn location(&self) -> String {
        self.default.location()
    }
    fn begin(&self, name: &str) -> Result<u64> {
        let keeper = self.keeper(name);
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
        self.store(self.keeper(name))?.read(name, offset, max)
    }
    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        // A prefix within a range's space past its slash names objects of
        // that range alone.
        let within = self.spaces.iter().find(|(space, _)| prefix.strip_prefix(space.as_str()).is_some_and(|rest| rest.starts_with('/')));
        if let Some((_, index)) = within {
            return self.store(Some(*index))?.list(prefix);
        }
        let mut names = Vec::new();
        for keeper in std::iter::once(None).chain((0..self.apart.len()).map(Some)) {
            names.extend(self.store(keeper)?.list(prefix)?.into_iter().filter(|name| self.keeper(name) == keeper));
        }
        names.sort_unstable();
        Ok(names)
    }
    fn remove(&self, name: &str) -> Result<()> {
        self.store(self.keeper(name))?.remove(name)
    }
    fn size(&self, name: &str) -> Result<u64> {
        self.store(self.keeper(name))?.size(name)
    }
    fn admits_copy(&self) -> Result<()> {
        self.apart.iter().try_for_each(|store| store.admits_copy())?;
        self.default.admits_copy()
    }
}

#[cfg(test)]
mod tests;
