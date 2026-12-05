//! \[DESIGN\] The local cache of a store's file system (RULES.md D1535). It
//! keeps in memory the chunks and decoded leaves of the files it read or
//! synced, by the objects they are, and holds no more than STORAGE.CACHE_BYTES. What a file holds
//! unsynced is counted against the same bound (`dirty`), so the clean
//! part shrinks as it grows. Past the bound, CLOCK, after Corbató (1968),
//! as the buffer pool's own policy, chooses what goes. The bound moves
//! as STORAGE.CACHE_BYTES does (RULES.md D2521). A chunk is always
//! in the store too, so what the cache lets go costs a fetch, never data.
//!
//! An object never changes once put, so nothing cached can be stale. A
//! write to a chunk goes to the file's unsynced chunks until it is put as
//! a new object.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::keys::Origin;
use super::tree::{Ref, Refs};
use crate::sync::lock_builtin;

/// \[DESIGN\] What the cache holds at a place.
#[derive(Debug, Clone)]
pub(crate) enum Cached {
    /// A chunk's bytes.
    Chunk(Arc<Vec<u8>>),
    /// A leaf's refs.
    Leaf(Arc<Refs>),
}

impl Cached {
    /// The bytes it is counted as holding.
    fn bytes(&self) -> usize {
        match self {
            Cached::Chunk(bytes) => bytes.len(),
            Cached::Leaf(refs) => refs.len().saturating_mul(size_of::<Option<Ref>>()),
        }
    }
}

/// \[DESIGN\] Where a cache entry is, the object it was read from or
/// put as, by its origin, kind, place and version. An object never
/// changes, so an entry is never stale, and copies that share an object
/// share its entry.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Place {
    /// Its origin.
    pub(crate) origin: Arc<Origin>,
    /// Whether it is a leaf, not a chunk.
    pub(crate) leaf: bool,
    /// Its chunk's or leaf's place in its file.
    pub(crate) index: u64,
    /// Its version.
    pub(crate) ver: u64,
}

impl Place {
    /// The place of the object `of` names, a leaf if `leaf`, at `index`.
    pub(crate) fn of(of: &Ref, leaf: bool, index: u64) -> Place {
        Place { origin: Arc::clone(&of.origin), leaf, index, ver: of.ver }
    }
}

/// An entry and whether it was used since the hand passed it.
struct Slot {
    place: Place,
    value: Cached,
    used: bool,
}

/// The entries, by place, in slots a CLOCK hand sweeps.
#[derive(Default)]
struct Slots {
    at: HashMap<Place, usize>,
    entries: Vec<Option<Slot>>,
    free: Vec<usize>,
    hand: usize,
    held: usize,
    /// The finds of an entry there, and of one not.
    hits: u64,
    misses: u64,
}

impl Slots {
    /// Drops the entry in slot `n`, if any.
    fn drop_slot(&mut self, n: usize) {
        if let Some(slot) = self.entries.get_mut(n).and_then(Option::take) {
            self.at.remove(&slot.place);
            self.held = self.held.saturating_sub(slot.value.bytes());
            self.free.push(n);
        }
    }

    /// Evicts entries, by CLOCK, until at most `bound` bytes are held. Each
    /// entry gets a second chance, so two sweeps drop every one.
    fn shrink_to(&mut self, bound: usize) {
        let mut looked = 0_usize;
        let sweeps = self.entries.len().saturating_mul(2);
        while self.held > bound && looked <= sweeps {
            let n = if self.hand < self.entries.len() { self.hand } else { 0 };
            self.hand = n.saturating_add(1);
            looked = looked.saturating_add(1);
            let used = self.entries.get_mut(n).and_then(Option::as_mut).map(|slot| std::mem::replace(&mut slot.used, false));
            if used == Some(false) {
                self.drop_slot(n);
            }
        }
    }
}

/// \[DESIGN\] The cache, as the module says.
pub(crate) struct Cache {
    /// Its bound, which STORAGE.CACHE_BYTES moves while it runs (RULES.md
    /// D2521).
    limit: AtomicUsize,
    dirty: AtomicUsize,
    slots: Mutex<Slots>,
}

impl Cache {
    /// An empty cache of `limit` bytes.
    pub(crate) fn new(limit: usize) -> Cache {
        Cache { limit: AtomicUsize::new(limit), dirty: AtomicUsize::new(0), slots: Mutex::new(Slots::default()) }
    }

    /// Its bound, in bytes.
    pub(crate) fn limit(&self) -> usize {
        self.limit.load(Ordering::Acquire)
    }

    /// Makes `limit` its bound, letting go of what it read past it at once
    /// (RULES.md D2521). What files hold unsynced stays until they are
    /// synced, as a writer past the bound writes back what it holds.
    pub(crate) fn set_limit(&self, limit: usize) {
        self.limit.store(limit, Ordering::Release);
        lock_builtin(&self.slots).shrink_to(limit.saturating_sub(self.dirty.load(Ordering::Acquire)));
    }

    /// What is at `place`, marked used.
    /// A find counts a hit and a miss counts a miss, under the lock the
    /// find takes, as INFORMATION_SCHEMA.SERVER shows them (RULES.md D3542).
    pub(crate) fn get(&self, place: &Place) -> Option<Cached> {
        let mut guard = lock_builtin(&self.slots);
        let slots = &mut *guard;
        let n = slots.at.get(place).copied();
        let found = n.and_then(|n| slots.entries.get_mut(n)).and_then(Option::as_mut).map(|slot| {
            slot.used = true;
            slot.value.clone()
        });
        if found.is_some() {
            slots.hits = slots.hits.saturating_add(1);
        } else {
            slots.misses = slots.misses.saturating_add(1);
        }
        found
    }

    /// The finds it had, and those it missed.
    pub(crate) fn hits_and_misses(&self) -> (u64, u64) {
        let slots = lock_builtin(&self.slots);
        (slots.hits, slots.misses)
    }

    /// Keeps `value` at `place`, in place of what was there, and lets
    /// others go to stay within the bound.
    pub(crate) fn put(&self, place: Place, value: Cached) {
        let mut slots = lock_builtin(&self.slots);
        if let Some(n) = slots.at.get(&place).copied() {
            slots.drop_slot(n);
        }
        let bytes = value.bytes();
        let bound = self.limit().saturating_sub(self.dirty.load(Ordering::Acquire)).saturating_sub(bytes);
        slots.shrink_to(bound);
        let slot = Some(Slot { place: place.clone(), value, used: false });
        let n = if let Some(n) = slots.free.pop() {
            if let Some(free) = slots.entries.get_mut(n) {
                *free = slot;
            }
            n
        } else {
            slots.entries.push(slot);
            slots.entries.len().saturating_sub(1)
        };
        slots.at.insert(place, n);
        slots.held = slots.held.saturating_add(bytes);
    }

    /// Counts `bytes` more held unsynced, and whether the bound is now
    /// passed, so the writer writes back what it holds.
    pub(crate) fn dirtied(&self, bytes: usize) -> bool {
        let dirty = self.dirty.fetch_add(bytes, Ordering::AcqRel).saturating_add(bytes);
        let limit = self.limit();
        lock_builtin(&self.slots).shrink_to(limit.saturating_sub(dirty));
        dirty > limit
    }

    /// Counts `bytes` fewer held unsynced.
    pub(crate) fn cleaned(&self, bytes: usize) {
        let mut now = self.dirty.load(Ordering::Acquire);
        while let Err(seen) = self.dirty.compare_exchange_weak(now, now.saturating_sub(bytes), Ordering::AcqRel, Ordering::Acquire) {
            now = seen;
        }
    }

    /// The bytes it holds, clean and unsynced.
    pub(crate) fn held(&self) -> usize {
        lock_builtin(&self.slots).held.saturating_add(self.dirty.load(Ordering::Acquire))
    }

    /// The bytes it counts held unsynced, for a test to check the count.
    #[cfg(feature = "test-hooks")]
    pub(crate) fn dirty(&self) -> usize {
        self.dirty.load(Ordering::Acquire)
    }
}

// Unit tests of the cache's bound (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(n: usize) -> Cached {
        Cached::Chunk(Arc::new(vec![0; n]))
    }

    fn at(n: u64) -> Place {
        Place { origin: Arc::new(Origin { space: "s".into(), file: 1 }), leaf: false, index: n, ver: 1 }
    }

    /// Verifies: [DESIGN] RULES.md D1535. The cache holds no more than its
    /// bound, an entry used since the hand passed stays over one not, and
    /// bytes held unsynced shrink the clean part, past the bound telling
    /// the writer to write back.
    #[test]
    fn the_cache_stays_within_its_bound() {
        let cache = Cache::new(300);
        for n in 0..3 {
            cache.put(at(n), chunk(100));
        }
        assert!(cache.get(&at(0)).is_some());
        cache.put(at(3), chunk(100));
        assert!(cache.held() <= 300);
        assert!(cache.get(&at(0)).is_some(), "the entry used stays");
        assert!(cache.get(&at(1)).is_none(), "the oldest unused goes");
        assert!(!cache.dirtied(200));
        assert!(cache.held() <= 300);
        assert!(cache.dirtied(200), "past the bound");
        cache.cleaned(400);
        assert!(cache.held() <= 300);
        let leaf = Place { leaf: true, ..at(0) };
        assert_ne!(leaf, at(0));
    }

    /// Verifies: [DESIGN] RULES.md D3542. Each find of an entry held counts
    /// a hit, and each of one not held a miss.
    #[test]
    fn the_cache_counts_its_hits_and_misses() {
        let cache = Cache::new(300);
        cache.put(at(0), chunk(100));
        assert!(cache.get(&at(0)).is_some());
        assert!(cache.get(&at(0)).is_some());
        assert!(cache.get(&at(1)).is_none());
        assert_eq!(cache.hits_and_misses(), (2, 1));
    }

    /// Verifies: [DESIGN] RULES.md D2521. A cache's bound lowered lets go
    /// of what it read past it at once, and raised keeps more.
    #[test]
    fn a_caches_bound_moves() {
        let cache = Cache::new(400);
        (0..4).for_each(|n| cache.put(at(n), chunk(100)));
        cache.set_limit(200);
        assert_eq!((cache.held(), cache.limit()), (200, 200));
        cache.set_limit(500);
        (4..9).for_each(|n| cache.put(at(n), chunk(100)));
        assert_eq!(cache.held(), 500);
    }
}
