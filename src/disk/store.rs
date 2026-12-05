//! \[DESIGN\] A file system whose files are kept in an object store, in the
//! database's own process (RULES.md D1530 to D1545). It is a `FileSystem`
//! like any other, so the log, the catalog, the data file and its side
//! files, and the loads' segments are kept in the store, through the same
//! file manager, shadowing and buffer pool as on local files. Only a cache
//! of what it read is kept locally, and the files a database never syncs,
//! its spill files and the log of older row versions, which go to a local
//! file system (`local`), as a crash loses them anyway.
//!
//! The store is a `BackupTarget` (RULES.md D166). Its objects are put
//! whole, never replaced, listed by prefix and read by range, which is all
//! an object store gives, and it may be a plug-in's provider's. Nothing is
//! ever written in place. A file is a tree of immutable objects
//! (`tree.rs`), and a database's directory is a space whose state is its
//! newest manifest (`space.rs`). A sync puts what changed and then the
//! next manifest, the one commit point (`sync.rs`).
//!
//! The paths a database uses outside a space, its directory's parents,
//! are directories only, kept in memory as they are made. A file outside a
//! space is refused, as a database lays out no file there.
//!
//! The submodules are these.
//!
//! * `keys` names the objects.
//! * `frame` frames and checks every object.
//! * `tree` cuts a file into chunks and leaves.
//! * `nodes` names a large file's leaves through levels of nodes.
//! * `manifest` encodes manifests, checkpoints and copy descriptors.
//! * `cache` is the local cache.
//! * `file` and `sync` are a file and how it is made durable.
//! * `space` is a database's directory, claimed and committed.
//! * `handle` is a file opened, and the routing of paths.
//! * `hooks` holds a write where a test asks, with `test-hooks` alone.
//! * `versions` keeps checkpoints and copies (`Versions`).
//! * `collect` sweeps the objects nothing names.
//! * `history` counts the bytes of the checkpoints kept but the newest,
//!   as each sweep walks and once after opening.
//! * `counts` counts the store's calls and the cache's hits and misses.
//! * `moved` moves or removes a whole space.
//! * `restoring` marks a space a restore makes until it is whole.
//! * `journal` is a space's local journal, which acknowledges its commits
//!   while STORAGE.JOURNAL names one, and `space/journaled.rs` how a
//!   space syncs, flushes and replays through it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

mod cache;
mod collect;
mod counts;
mod file;
mod frame;
mod handle;
mod history;
#[cfg(feature = "test-hooks")]
mod hooks;
mod journal;
pub(crate) mod keys;
mod manifest;
mod moved;
mod nodes;
mod restoring;
mod space;
mod sync;
mod tree;
mod versions;

pub use counts::StoreCounts;
pub use frame::STORE_FORMAT;
#[cfg(feature = "test-hooks")]
pub use history::hold_walk;
pub use history::{HistoryCount, StoreHistory};
#[cfg(feature = "test-hooks")]
pub use hooks::{Pause, pause_next_write};
pub use journal::JournalOptions;
pub use keys::space_name;
pub use manifest::Descriptor;
pub use nodes::NODE_REFS;
pub use tree::{CHUNK_BYTES, INLINE_LEAVES, LEAF_CHUNKS};
pub use versions::{Branch, Checkpointed, CopyOf, KeptCheckpoint, Versions};

use self::cache::{Cache, Cached, Place};
use self::frame::{Framed, unframe};
use self::keys::Kind;
use self::space::Space;
use self::tree::{Ref, Refs, decode_refs};
use crate::backup::target::BackupTarget;
use crate::disk::io::FileSystem;
use crate::error::{Code, Result};
use crate::memory::{MemoryBudget, Reservation};
use crate::sync::lock;

/// \[DESIGN\] What a store's file system is made of.
#[derive(Clone)]
pub struct StoreOptions {
    /// The bytes its cache holds at most (STORAGE.CACHE_BYTES).
    pub cache_bytes: usize,
    /// Where the files a database never syncs go, the spill files and the
    /// log of older row versions.
    pub local: Arc<dyn FileSystem>,
    /// The budget its cache is reserved of, if any (RULES.md D38).
    pub budget: Option<Arc<MemoryBudget>>,
}

/// \[DESIGN\] What every handle of a store's file system shares.
pub(crate) struct Shared {
    /// The store, its calls counted.
    pub(crate) store: Arc<dyn BackupTarget>,
    /// The same store, for its counts (`counts.rs`).
    counted: Arc<counts::Counted>,
    /// The local cache.
    pub(crate) cache: Cache,
    /// The local file system of files never synced.
    pub(crate) local: Arc<dyn FileSystem>,
    /// The spaces locked, by directory.
    pub(crate) spaces: Mutex<BTreeMap<PathBuf, Arc<Space>>>,
    /// The directories made outside any space.
    pub(crate) outside: Mutex<BTreeSet<PathBuf>>,
    /// The directories a restore makes through this file system, whose
    /// spaces it claims though they are marked (RULES.md D3591).
    pub(crate) restoring: Mutex<BTreeSet<PathBuf>>,
    /// How its spaces' journals are kept, if STORAGE.JOURNAL names a
    /// directory for them (RULES.md D3592).
    pub(crate) journal: Option<JournalOptions>,
    /// What asks for a flush once a journal holds STORAGE.JOURNAL_BYTES.
    pub(crate) wake: Mutex<Option<Wake>>,
    /// STORAGE.JOURNAL_BYTES, as it is now.
    pub(crate) journal_bound: std::sync::atomic::AtomicU64,
    /// The journals its spaces hold, by the space's name, each with the
    /// fence of the space holding it, so a claim of a space again by this
    /// file system takes the journal over from the older claim (RULES.md
    /// D3595).
    pub(crate) journals: Mutex<BTreeMap<String, (std::sync::Weak<journal::Journal>, Arc<std::sync::atomic::AtomicBool>)>>,
    /// The journals a claim gave up, by the directory of their space, told
    /// once (RULES.md D3594).
    pub(crate) discarded: Mutex<BTreeMap<PathBuf, String>>,
    /// The cache's bytes, held of the budget while it lives.
    held: Mutex<Option<Reservation>>,
}

/// \[EXTENSION\] What asks for a flush of a store's journals, the job
/// `turborel-journal` of the database on it (RULES.md D3592).
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// \[DESIGN\] A file system over an object store, as the module says.
#[derive(Clone)]
pub struct StoreFileSystem {
    shared: Arc<Shared>,
}

impl StoreFileSystem {
    /// The file system over `store`, made as `options` say.
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if the budget has no room for its cache.
    pub fn new(store: Arc<dyn BackupTarget>, options: StoreOptions) -> Result<StoreFileSystem> {
        StoreFileSystem::journaled(store, options, None)
    }

    /// \[EXTENSION\] The file system over `store`, made as `options` say,
    /// whose spaces' commits a local journal acknowledges if `journal` says
    /// where (RULES.md D3592).
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if the budget has no room for its cache.
    pub fn journaled(store: Arc<dyn BackupTarget>, options: StoreOptions, journal: Option<JournalOptions>) -> Result<StoreFileSystem> {
        let held = options.budget.as_ref().map(|b| b.reserve(options.cache_bytes, "the store's cache")).transpose()?;
        let held = held.map(|mut r| {
            r.stand();
            r
        });
        let counted = Arc::new(counts::Counted::over(store));
        let target: Arc<dyn BackupTarget> = Arc::<counts::Counted>::clone(&counted);
        let shared = Shared {
            store: target,
            counted,
            cache: Cache::new(options.cache_bytes),
            local: options.local,
            spaces: Mutex::new(BTreeMap::new()),
            outside: Mutex::new(BTreeSet::new()),
            restoring: Mutex::new(BTreeSet::new()),
            journal_bound: std::sync::atomic::AtomicU64::new(journal.as_ref().map_or(u64::MAX, |j| j.bytes)),
            journal,
            wake: Mutex::new(None),
            journals: Mutex::new(BTreeMap::new()),
            discarded: Mutex::new(BTreeMap::new()),
            held: Mutex::new(held),
        };
        Ok(StoreFileSystem { shared: Arc::new(shared) })
    }

    /// The bytes its cache holds now, clean and unsynced.
    pub fn cached_bytes(&self) -> usize {
        self.shared.cache.held()
    }

    /// The bound of its cache.
    pub fn cache_limit(&self) -> usize {
        self.shared.cache.limit()
    }

    /// \[EXTENSION\] What it counted of its work, as SERVER shows it
    /// (RULES.md D3542).
    pub fn counts(&self) -> StoreCounts {
        let (cache_hits, cache_misses) = self.shared.cache.hits_and_misses();
        let cache_bytes = u64::try_from(self.shared.cache.held()).unwrap_or(u64::MAX);
        StoreCounts { cache_bytes, cache_hits, cache_misses, ..self.shared.counted.now() }
    }

    /// \[DESIGN\] Makes its cache hold `bytes` at most, as
    /// STORAGE.CACHE_BYTES changes (RULES.md D2521). Its share of the
    /// budget is reserved first, so a growth refused leaves it as it was.
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if the budget cannot grant a growth.
    pub fn resize(&self, bytes: usize) -> Result<()> {
        if let Some(held) = lock(&self.shared.held)?.as_mut() {
            held.resize(bytes)?;
        }
        self.shared.cache.set_limit(bytes);
        Ok(())
    }
}

/// The objects of `prefix` in the store.
pub(crate) fn list(shared: &Shared, prefix: &str) -> Result<Vec<String>> {
    shared.store.list(prefix)
}

/// The bytes of object `name`, whole.
///
/// # Errors
///
/// SQLCODE -915 if it cannot be read, or is not there, as a store's
/// object a manifest names must be.
pub(crate) fn get(shared: &Shared, name: &str) -> Result<Vec<u8>> {
    shared.store.read(name, 0, u32::MAX).map_err(|e| if e.code == Code::Api { frame::damaged(name, "it is not in the store") } else { e })
}

/// The bytes of object `name`, if it is there.
pub(crate) fn get_if(shared: &Shared, name: &str) -> Result<Option<Vec<u8>>> {
    if shared.store.list(name)?.iter().any(|n| n == name) { get(shared, name).map(Some) } else { Ok(None) }
}

/// Puts object `name` of `bytes`, whole, and whether it was made, not
/// there before (RULES.md D1531).
///
/// # Errors
///
/// SQLCODE -915 if it could not be made.
pub(crate) fn put_new(shared: &Shared, name: &str, bytes: &[u8]) -> Result<bool> {
    let upload = shared.store.begin(name)?;
    let written = shared.store.write(upload, bytes);
    if let Err(e) = written {
        // The failure to write is what is reported, and an upload not
        // finished is never an object.
        let _ = shared.store.abandon(upload);
        return Err(e);
    }
    match shared.store.finish(upload) {
        Ok(()) => Ok(true),
        Err(e) => {
            if e.code == Code::Api {
                return Ok(false);
            }
            Err(e)
        }
    }
}

/// The bytes of chunk `chunk` that `r` names, a whole chunk, through the
/// cache.
pub(crate) fn fetch_chunk(shared: &Shared, r: &Ref, chunk: u64) -> Result<Arc<Vec<u8>>> {
    let place = Place::of(r, false, chunk);
    if let Some(Cached::Chunk(bytes)) = shared.cache.get(&place) {
        return Ok(bytes);
    }
    let name = r.key(Kind::Chunk, chunk);
    let object = get(shared, &name)?;
    let mut bytes = unframe(Framed::Chunk, &name, &object)?.to_vec();
    bytes.resize(CHUNK_BYTES, 0);
    let bytes = Arc::new(bytes);
    shared.cache.put(place, Cached::Chunk(Arc::clone(&bytes)));
    Ok(bytes)
}

/// The refs of leaf `leaf` that `r` names, through the cache.
pub(crate) fn fetch_leaf(shared: &Shared, r: &Ref, leaf: u64) -> Result<Arc<Refs>> {
    let place = Place::of(r, true, leaf);
    if let Some(Cached::Leaf(refs)) = shared.cache.get(&place) {
        return Ok(refs);
    }
    let name = r.key(Kind::Leaf, leaf);
    let refs = Arc::new(decode_refs(unframe(Framed::Leaf, &name, &get(shared, &name)?)?)?);
    shared.cache.put(place, Cached::Leaf(Arc::clone(&refs)));
    Ok(refs)
}

/// The space locked whose directory holds `path`, and `path` within it.
pub(crate) fn space_of(shared: &Shared, path: &Path) -> Result<Option<(Arc<Space>, PathBuf)>> {
    let spaces = lock(&shared.spaces)?;
    Ok(spaces.iter().rev().find_map(|(dir, space)| path.strip_prefix(dir).ok().map(|rel| (Arc::clone(space), rel.to_path_buf()))))
}
