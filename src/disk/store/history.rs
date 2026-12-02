//! \[DESIGN\] The bytes a store keeps of a space's history (RULES.md D2532).
//! They are the bytes of the space's own objects that only its kept
//! checkpoints other than the newest name. That is each such checkpoint's
//! object and manifest, and the chunks, leaves, roots and nodes of every
//! level of a root (RULES.md D1631) of the page versions they read that
//! neither the newest checkpoint nor the space's last manifest reads.
//! Those are the bytes STORAGE.RETAIN_SECONDS, and a copy's pin, keep so a
//! copy can reach back. The newest checkpoint is what recovery needs, so
//! it is no history.
//!
//! Which objects these are changes only as the checkpoints kept change,
//! which is as a checkpoint is recorded. A version an older checkpoint and
//! the last manifest both read is read by every manifest between, the
//! newest checkpoint's too, as a version is never written again. So the
//! count is made by the sweep after each checkpoint, of the objects it
//! walks past and keeps (`collect.rs`), and kept with the space. A read of
//! it is a lock and a copy, and never walks (RULES.md D2533).
//!
//! A space claimed has no count until one is made. The database's job
//! `turborel-history` walks the space once after it opens, as a sweep
//! would but taking nothing, and holds no lock as it walks, so no reader
//! waits for it. A count made by a sweep meanwhile supersedes the walk's,
//! which is then dropped whole, so no count is ever half made. A count
//! that fails leaves none, and the next checkpoint's sweep makes one. Each
//! object's size is asked of the store once, as it first becomes history,
//! and kept while it stays.

use std::collections::BTreeMap;
use std::sync::Mutex;

use super::collect::{Live, Read, is_live, live_of, read_kept};
use super::keys::{self, Kind};
use super::manifest::Manifest;
use super::space::Space;
use super::{Shared, list};
use crate::error::Result;
use crate::sync::lock;

/// \[DESIGN\] The bytes a store keeps of a database's history, its
/// checkpoints kept but the newest (RULES.md D2532).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StoreHistory {
    /// The bytes of their checkpoint objects and manifests.
    pub checkpoint_bytes: u64,
    /// The bytes of the page versions only they read, the chunks, leaves
    /// and roots behind them.
    pub version_bytes: u64,
}

/// \[DESIGN\] What a database's file system says of the bytes of its
/// history it keeps (RULES.md D2533).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryCount {
    /// It keeps no versions' bytes apart, as a store does.
    NoStore,
    /// It keeps them, not yet counted since the database opened.
    Uncounted,
    /// It keeps these.
    Counted(StoreHistory),
}

/// What a space keeps of its history's bytes: each object's size, and
/// their sums, none until counted. `made` is the number of counts a sweep
/// made or failed, by which a walk knows it was superseded.
#[derive(Default)]
pub(crate) struct Counted {
    sizes: BTreeMap<String, u64>,
    bytes: Option<StoreHistory>,
    made: u64,
}

impl Counted {
    /// The sums, if counted.
    pub(crate) fn read(&self) -> HistoryCount {
        self.bytes.map_or(HistoryCount::Uncounted, HistoryCount::Counted)
    }

    /// Drops the sums, as a sweep's count failed, so a walk under way is
    /// dropped too.
    fn forget(&mut self) {
        self.bytes = None;
        self.made = self.made.wrapping_add(1);
    }
}

/// Counts what the sweep `swept` found of `space`'s history, as the module
/// says. A count that fails leaves none, and fails no checkpoint.
///
/// # Errors
///
/// The sweep's, which leaves no count.
pub(super) fn swept(shared: &Shared, space: &Space, swept: Result<Vec<(String, bool)>>) -> Result<()> {
    let names = match swept {
        Ok(names) => names,
        Err(e) => {
            lock(&space.history)?.forget();
            return Err(e);
        }
    };
    if count(shared, &space.history, names, None).is_err() {
        lock(&space.history)?.forget();
    }
    Ok(())
}

/// Walks `space` and counts its history, unless a count was made, as the
/// module says. A walk a sweep's count superseded is dropped, its error
/// too.
///
/// # Errors
///
/// SQLCODE -915 if the store cannot be read; -916 if a manifest or leaf
/// read is damaged.
pub(super) fn walk(shared: &Shared, space: &Space) -> Result<()> {
    let made = {
        let history = lock(&space.history)?;
        if history.bytes.is_some() {
            return Ok(());
        }
        history.made
    };
    let names = walked(shared, space);
    #[cfg(feature = "test-hooks")]
    held();
    match names.and_then(|names| count(shared, &space.history, names, Some(made))) {
        Err(e) if lock(&space.history)?.made == made => Err(e),
        Ok(()) | Err(_) => Ok(()),
    }
}

/// The names of the objects of `space`'s history, and whether each is a
/// page version's, as a sweep finds them but taking nothing.
fn walked(shared: &Shared, space: &Space) -> Result<Vec<(String, bool)>> {
    let read = read_kept(shared, space)?;
    let mut found = Found::begin(shared, space, &read)?;
    if found.now.is_none() {
        return Ok(found.names);
    }
    let ever = live_of(shared, space, &read.manifests)?;
    for prefix in keys::tree_prefixes(&space.name) {
        for name in list(shared, &prefix)? {
            let Some(object) = keys::parse_tree(&space.name, &name) else { continue };
            if is_live(shared, (&ever, &space.name), object)? {
                found.note(shared, space, name, object)?;
            }
        }
    }
    Ok(found.names)
}

/// Sizes `names` and keeps their sums in `cell`. Of a walk, `began` is
/// the number of counts made as it began, and its sums are dropped if one
/// was made since. No lock is held as the store is asked.
fn count(shared: &Shared, cell: &Mutex<Counted>, names: Vec<(String, bool)>, began: Option<u64>) -> Result<()> {
    let known: BTreeMap<String, u64> = {
        let history = lock(cell)?;
        names.iter().filter_map(|(name, _)| history.sizes.get(name).map(|size| (name.clone(), *size))).collect()
    };
    let (mut sizes, mut bytes) = (BTreeMap::new(), StoreHistory::default());
    for (name, version) in names {
        let size = match known.get(&name) {
            Some(size) => *size,
            None => shared.store.size(&name)?,
        };
        let sum = if version { &mut bytes.version_bytes } else { &mut bytes.checkpoint_bytes };
        *sum = sum.saturating_add(size);
        sizes.insert(name, size);
    }
    let mut history = lock(cell)?;
    match began {
        Some(made) if history.made != made || history.bytes.is_some() => return Ok(()),
        Some(_) => {}
        None => history.made = history.made.wrapping_add(1),
    }
    history.sizes = sizes;
    history.bytes = Some(bytes);
    Ok(())
}

/// The objects of a space's history a walk of it finds. They are the
/// objects of its kept checkpoints but the newest, and the page versions
/// live as of a kept checkpoint that the newest and the last manifest,
/// `now`, do not read. There is no `now` if no older checkpoint is kept,
/// so no history.
pub(super) struct Found {
    now: Option<Live>,
    pub(super) names: Vec<(String, bool)>,
}

impl Found {
    /// What a walk of the space `read` was read of begins with.
    pub(super) fn begin(shared: &Shared, space: &Space, read: &Read) -> Result<Found> {
        let (durable, kept) = (&read.durable, &read.kept);
        let newest = kept.iter().map(|k| k.through).max();
        let newest_seq = kept.iter().find(|k| Some(k.through) == newest).map(|k| k.seq);
        let mut names = Vec::new();
        for k in kept.iter().filter(|k| Some(k.through) != newest && k.seq != durable.seq) {
            names.push((keys::checkpoint(&space.name, k.through, k.seq), false));
            names.push((keys::manifest(&space.name, k.seq), false));
        }
        if names.is_empty() {
            return Ok(Found { now: None, names });
        }
        let present: Vec<Manifest> = read.manifests.iter().filter(|m| m.seq == durable.seq || Some(m.seq) == newest_seq).cloned().collect();
        Ok(Found { now: Some(live_of(shared, space, &present)?), names })
    }

    /// Notes object `name`, `object`, live as of a kept checkpoint, as of
    /// the history if `now` does not read it.
    pub(super) fn note(&mut self, shared: &Shared, space: &Space, name: String, object: (Kind, u64, u64, u64)) -> Result<()> {
        if let Some(now) = &self.now
            && !is_live(shared, (now, &space.name), object)?
        {
            self.names.push((name, true));
        }
        Ok(())
    }
}

#[cfg(feature = "test-hooks")]
std::thread_local! {
    /// What this thread's next walk runs before it counts (`hold_walk`).
    static HOLD: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

/// \[DESIGN\] Runs `hold` on this thread as its next walk of a space's
/// history has found the objects of it, before it sizes them and keeps
/// their sums (RULES.md D2533). So a test holds the walk while it reads
/// the count, or takes a checkpoint whose count supersedes the walk's.
#[cfg(feature = "test-hooks")]
pub fn hold_walk(hold: Box<dyn FnOnce()>) {
    HOLD.with(|slot| slot.replace(Some(hold)));
}

/// Runs what this thread's next walk was given to run, if any.
#[cfg(feature = "test-hooks")]
fn held() {
    if let Some(hold) = HOLD.with(std::cell::RefCell::take) {
        hold();
    }
}
