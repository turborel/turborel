//! \[DESIGN\] The headers of frozen row groups held in memory (RULES.md
//! D31, D1090). A group's header, read from its pages, is kept while it
//! was read recently, so a group a query reads again is not read again.
//! The headers of a store's tables together take at most the bytes its
//! setting says (`COLUMNSTORE.HEADER_CACHE_BYTES`), as `Group::bytes`
//! reckons them. What it holds is reserved of the database's memory
//! budget, a `CHUNK` at a time. A header the budget has no room for is
//! read each time it is needed.
//!
//! \[DESIGN\] (RULES.md D3856) By default it is bound by nothing but the
//! budget. What a store's headers need is the groups its queries read
//! times the columns read of each times a column's bytes in a header
//! (`Group::bytes`), which a fixed share of the budget fits only by
//! chance. A share too small for the headers a set of queries reads makes
//! each query read again those another pushed out. So the cache holds
//! what its reads ask, within the budget, as a holder that yields
//! (`memory::Yields`, RULES.md D3858). A reservation the budget would
//! refuse first takes back headers, those not read lately first, as the
//! cache gives them up itself.
//!
//! A header held is kept in its group's own `Slot`, which the group's
//! entry of its table's directory holds. So reading one held takes no lock
//! of the cache and looks nothing up, and scans and fetches of many
//! threads share no word but the group's own. The cache keeps the bytes.
//! It gives headers up in the order they were put, and passes over once
//! each one read since it was last passed over, so those read lately stay.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use super::group::Group;
use crate::disk::buffer::FileId;
use crate::disk::pager::PageId;
use crate::error::Result;
use crate::hash::xxhash::Xxh3Map;
use crate::memory::{MemoryBudget, Reservation, Yields};
use crate::settings::{Definition, Effect, Kind, SeenBy};
use crate::sync::{lock_builtin, read};
use crate::value::{Decimal, Value};

/// \[DESIGN\] The most bytes of headers a cache holds until it is given a
/// budget (`use_budget`), as a table opened alone has none, and its bound
/// is that budget's (RULES.md D3856).
pub const HEADER_CACHE_BYTES: usize = 16 << 20;
/// The value of the setting that says the bound is the budget's, the
/// headers held as a holder that yields (RULES.md D3856, D3858).
const BY_BUDGET: i128 = -1;
/// \[DESIGN\] The name of the setting of the most bytes of headers a store
/// holds, under the store's own name (RULES.md D36).
const HEADER_CACHE_SETTING: &str = "HEADER_CACHE_BYTES";

/// The name of the setting of the most bytes of headers the store `store`
/// holds, as `COLUMNSTORE.HEADER_CACHE_BYTES`.
pub fn setting_name(store: &str) -> String {
    format!("{}.{HEADER_CACHE_SETTING}", store.to_ascii_uppercase())
}

/// The setting of the most bytes of headers the store `store` holds, a
/// database's, taking effect at once.
pub fn declared(store: &str) -> Definition {
    Definition {
        name: setting_name(store),
        kind: Kind::Integer { min: BY_BUDGET, max: i128::from(i64::MAX) },
        default: Value::Exact(Decimal::new(BY_BUDGET, 0)),
        per_session: false,
        node: false,
        effect: Effect::Statement,
        doc: "The bytes of the headers of frozen row groups the column store holds in memory at most, of its tables together, \
              reserved of MEMORY.BUDGET_BYTES as they are held. Zero means none, each read as it is needed, and -1 \
              means as many as MEMORY.BUDGET_BYTES has room for, given back first when other work needs the memory."
            .to_owned(),
        seen_by: SeenBy::Everyone,
    }
}

/// The most bytes of headers a store holds, given its setting `said` and a
/// memory budget of `budget` bytes. It is what the setting says, or the
/// whole budget if the setting is -1, within which the headers give back
/// what other work needs (RULES.md D3856).
pub fn bound(said: i128, budget: usize) -> usize {
    if said < 0 {
        return budget;
    }
    usize::try_from(said).unwrap_or(usize::MAX)
}

/// \[DESIGN\] The bytes reserved of the budget at once, 1 MiB.
const CHUNK: usize = 1 << 20;

/// \[DESIGN\] Where a group's header is held, if it is. Each group has its
/// own, read with no lock of the cache (see the module's documentation).
#[derive(Default)]
pub struct Slot {
    group: RwLock<Option<Arc<Group>>>,
    /// Set as it is read, until the cache passes over it.
    read: AtomicBool,
}

impl Slot {
    /// The header, if it is held, counted as read now.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a thread panicked while it held the slot.
    pub fn get(&self) -> Result<Option<Arc<Group>>> {
        let Some(group) = read(&self.group)?.clone() else { return Ok(None) };
        // Written only as it changes, so readers of one group at once
        // share its line and do not take it from each other's cores.
        if !self.read.load(Ordering::Relaxed) {
            self.read.store(true, Ordering::Relaxed);
        }
        Ok(Some(group))
    }

    /// The header, if it is held, not counted as a read.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a thread panicked while it held the slot.
    pub fn peek(&self) -> Result<Option<Arc<Group>>> {
        Ok(read(&self.group)?.clone())
    }

    /// Makes `group` what it holds. A write replaces the whole of what a
    /// slot holds, so nothing half changed is kept. A slot a panic poisoned
    /// is therefore written all the same, and its poison cleared, so that
    /// the next read finds the header written.
    fn set(&self, group: Option<Arc<Group>>) {
        *self.group.write().unwrap_or_else(PoisonError::into_inner) = group;
        self.group.clear_poison();
    }
}

/// A header held, with its slot, its bytes, and when it was put.
struct Held {
    slot: Arc<Slot>,
    bytes: usize,
    tick: u64,
}

/// What the cache holds, under its lock.
#[derive(Default)]
struct Headers {
    by_page: Xxh3Map<(FileId, PageId), Held>,
    /// The headers in the order they were put, or passed over, each with
    /// when it was put. An entry given up or put again since is passed by.
    queue: VecDeque<(u64, (FileId, PageId))>,
    /// The bytes of the headers held.
    bytes: usize,
    /// The bytes reserved of the budget for them.
    reserved: Vec<Reservation>,
    tick: u64,
}

/// \[DESIGN\] The headers of a store's groups held in memory.
pub struct HeaderCache {
    headers: Mutex<Headers>,
    most: AtomicUsize,
    budget: RwLock<Option<Arc<MemoryBudget>>>,
}

impl Default for HeaderCache {
    fn default() -> Self {
        HeaderCache::new(HEADER_CACHE_BYTES)
    }
}

impl HeaderCache {
    /// A cache of `most` bytes at most, holding none yet.
    pub fn new(most: usize) -> HeaderCache {
        HeaderCache { headers: Mutex::default(), most: AtomicUsize::new(most), budget: RwLock::new(None) }
    }

    /// Makes `most` the bytes it holds at most from now on, giving up
    /// headers until it holds no more.
    pub fn set_most(&self, most: usize) {
        self.most.store(most, Ordering::Relaxed);
        let mut headers = lock_builtin(&self.headers);
        while headers.bytes > most && headers.oldest() {}
    }

    /// Makes `budget` the one what it holds is reserved of, and registers
    /// it there as a holder that yields (RULES.md D3856, D3858). It is
    /// replaced whole, as a slot's header is (`Slot::set`).
    pub fn use_budget(self: &Arc<Self>, budget: Arc<MemoryBudget>) {
        let yielding: Arc<dyn Yields> = Arc::clone(self) as Arc<dyn Yields>;
        budget.register_yielding(Arc::downgrade(&yielding));
        *self.budget.write().unwrap_or_else(PoisonError::into_inner) = Some(budget);
        self.budget.clear_poison();
    }

    /// Holds `group`, the header of page `page` of file `file`, in `slot`,
    /// giving up others as it must. It is not held if it is larger than
    /// the cache, or the budget has no room for it.
    pub fn put(&self, (file, page): (FileId, PageId), slot: &Arc<Slot>, group: &Arc<Group>) {
        let (bytes, most) = (group.bytes(), self.most.load(Ordering::Relaxed));
        if bytes > most {
            return;
        }
        let mut headers = lock_builtin(&self.headers);
        headers.forget((file, page));
        while headers.bytes.saturating_add(bytes) > most && headers.oldest() {}
        // A budget whose lock a panic poisoned cannot be trusted to bound
        // the header, so it is not held.
        let Ok(budget) = read(&self.budget).map(|b| b.clone()) else { return };
        while headers.reserved_bytes() < headers.bytes.saturating_add(bytes) {
            match budget.as_ref().map(|b| b.reserve(CHUNK, "the headers of frozen row groups")) {
                Some(Ok(more)) => headers.reserved.push(more),
                // With no budget yet, it is held within the cache's bound alone.
                None => break,
                Some(Err(_)) => {
                    if !headers.oldest() {
                        return;
                    }
                }
            }
        }
        let tick = headers.tick.saturating_add(1);
        headers.tick = tick;
        headers.bytes = headers.bytes.saturating_add(bytes);
        headers.queue.push_back((tick, (file, page)));
        slot.set(Some(Arc::clone(group)));
        headers.by_page.insert((file, page), Held { slot: Arc::clone(slot), bytes, tick });
    }

    /// Gives up the header of page `page` of file `file`, if it holds it,
    /// because its group is no more.
    pub fn forget(&self, key: (FileId, PageId)) {
        lock_builtin(&self.headers).forget(key);
    }

    /// The bytes of the headers it holds, and how many.
    pub fn held(&self) -> (usize, usize) {
        let headers = lock_builtin(&self.headers);
        (headers.bytes, headers.by_page.len())
    }
}

impl Yields for HeaderCache {
    /// \[DESIGN\] (RULES.md D3856) Gives up headers, those not read lately
    /// first, until `bytes` of the budget are given back or none is held.
    /// A cache whose lock is held, as it reserves for a header on this
    /// thread or another, gives back none, so a reservation it makes never
    /// waits on itself.
    fn give_back(&self, bytes: usize) -> usize {
        let Ok(mut headers) = self.headers.try_lock() else { return 0 };
        let before = headers.reserved_bytes();
        while before.saturating_sub(headers.reserved_bytes()) < bytes && headers.oldest() {}
        before.saturating_sub(headers.reserved_bytes())
    }
}

impl Headers {
    fn reserved_bytes(&self) -> usize {
        self.reserved.len().saturating_mul(CHUNK)
    }

    /// Gives up the header put longest ago of those not read since they
    /// were last passed over, each one read passed over once. It returns
    /// whether there was one to give up.
    fn oldest(&mut self) -> bool {
        // Each header is passed over at most once, so twice their number
        // of looks finds one, whatever is read meanwhile.
        let mut looks = self.queue.len().saturating_mul(2);
        while let Some((tick, key)) = self.queue.pop_front() {
            let Some(held) = self.by_page.get(&key).filter(|h| h.tick == tick) else { continue };
            looks = looks.saturating_sub(1);
            if looks > 0 && held.slot.read.swap(false, Ordering::Relaxed) {
                self.queue.push_back((tick, key));
                continue;
            }
            self.forget(key);
            return true;
        }
        false
    }

    /// Takes out the header of `key`, and gives back what the budget no
    /// longer needs. Its place in the queue is passed by when it is come
    /// to.
    fn forget(&mut self, key: (FileId, PageId)) {
        if let Some(held) = self.by_page.remove(&key) {
            held.slot.set(None);
            self.bytes = self.bytes.saturating_sub(held.bytes);
        }
        while self.reserved_bytes().saturating_sub(CHUNK) >= self.bytes && self.reserved.pop().is_some() {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A group of no columns, its least row id `first`.
    fn group(first: u64) -> Arc<Group> {
        Arc::new(Group {
            first,
            last: first,
            rows: 1,
            ids: Vec::new(),
            by_id: Vec::new(),
            keys: Vec::new(),
            columns: Vec::new(),
            order: Vec::new(),
            pax: false,
            edges: Vec::new(),
            sketched: Vec::new(),
            sketches: Vec::new(),
            lanes: Vec::new(),
            header: vec![PageId(first)],
            place: (FileId(0), 0),
        })
    }

    const FILE: FileId = FileId(1);

    /// A slot for each of pages 0 to 9.
    fn slots() -> Vec<Arc<Slot>> {
        (0..10).map(|_| Arc::new(Slot::default())).collect()
    }

    /// Puts the header of page `page` in its slot of `slots`.
    fn put(cache: &HeaderCache, slots: &[Arc<Slot>], page: u64) {
        cache.put((FILE, PageId(page)), &slots[usize::try_from(page).unwrap()], &group(page));
    }

    /// Verifies: [DESIGN] RULES.md D31, D1090, headers held. A header put
    /// is given back by its slot, and none other. Past its bound, the
    /// header put longest ago and not read since is given up first, and
    /// one read since is kept. A header larger than the bound is not held.
    /// One forgotten is given up, its bytes too.
    #[test]
    fn headers_not_read_lately_go_first() {
        let size = group(0).bytes();
        let (cache, slots) = (HeaderCache::new(size.saturating_mul(2)), slots());
        put(&cache, &slots, 1);
        put(&cache, &slots, 2);
        assert_eq!(slots[1].get().unwrap().map(|g| g.first), Some(1));
        assert!(slots[9].get().unwrap().is_none());
        put(&cache, &slots, 3);
        assert!(slots[2].get().unwrap().is_none(), "not read since it was put");
        assert!(slots[1].get().unwrap().is_some() && slots[3].get().unwrap().is_some());
        assert_eq!(cache.held(), (size.saturating_mul(2), 2));
        cache.forget((FILE, PageId(1)));
        assert_eq!(cache.held(), (size, 1));
        assert!(slots[1].get().unwrap().is_none(), "forgotten");
        let small = HeaderCache::new(size.saturating_sub(1));
        put(&small, &slots, 4);
        assert_eq!(small.held(), (0, 0), "larger than the bound");
        assert!(slots[4].get().unwrap().is_none());
    }

    /// Verifies: [DESIGN] RULES.md D1090, headers held. A header read is
    /// passed over once, not for ever, so when every header held was read
    /// the one put longest ago is given up. A header looked at without
    /// being read (`Slot::peek`) is not kept by it. A header put again is
    /// held once.
    #[test]
    fn a_header_read_is_passed_over_once() {
        let size = group(0).bytes();
        let (cache, slots) = (HeaderCache::new(size.saturating_mul(2)), slots());
        put(&cache, &slots, 1);
        put(&cache, &slots, 2);
        assert!(slots[1].get().unwrap().is_some() && slots[2].get().unwrap().is_some());
        put(&cache, &slots, 3);
        assert!(slots[1].peek().unwrap().is_none(), "every one read: the one put longest ago");
        assert!(slots[2].peek().unwrap().is_some() && slots[3].peek().unwrap().is_some());
        put(&cache, &slots, 4);
        assert!(slots[2].peek().unwrap().is_none(), "passed over once already, looked at but not read since");
        put(&cache, &slots, 4);
        assert_eq!(cache.held(), (size.saturating_mul(2), 2), "put again, held once");
        assert!(slots[3].peek().unwrap().is_some() && slots[4].peek().unwrap().is_some());
    }

    /// Verifies: [DESIGN] RULES.md D31, D36, D1090, headers held. A bound
    /// lowered gives up headers until the cache holds no more, and bounds
    /// those put after. Raised, it holds more again, and 0 holds none. Its
    /// setting is named under the store's name. It says its bytes, or a
    /// whole memory budget if -1 (D3856).
    #[test]
    fn a_bound_changed_takes_effect_at_once() {
        let size = group(0).bytes();
        let (cache, slots) = (HeaderCache::new(size.saturating_mul(3)), slots());
        for page in 1..=3_u64 {
            put(&cache, &slots, page);
        }
        cache.set_most(size);
        assert_eq!(cache.held(), (size, 1));
        assert!(slots[3].get().unwrap().is_some(), "the one put last kept");
        put(&cache, &slots, 4);
        assert_eq!(cache.held(), (size, 1), "bounded after");
        cache.set_most(size.saturating_mul(2));
        put(&cache, &slots, 5);
        assert_eq!(cache.held(), (size.saturating_mul(2), 2), "raised");
        cache.set_most(0);
        assert_eq!(cache.held(), (0, 0), "none");
        assert!(slots.iter().all(|s| s.peek().unwrap().is_none()));
        assert_eq!(setting_name("columnstore"), "COLUMNSTORE.HEADER_CACHE_BYTES");
        assert_eq!(bound(4096, 1 << 30), 4096);
        assert_eq!(bound(0, 1 << 30), 0);
        assert_eq!(bound(-1, 1 << 30), 1 << 30, "the budget's");
        assert_eq!(bound(-1, 64_usize << 30_u32), 64_usize << 30_u32);
    }

    /// Verifies: [DESIGN] RULES.md D31, D38, headers held. What the cache
    /// holds is reserved of the budget a chunk at a time, and given back
    /// as it gives headers up. With no room in the budget, a header is not
    /// held.
    #[test]
    fn headers_are_reserved_of_the_budget() {
        let budget = MemoryBudget::new(CHUNK.saturating_mul(4));
        let (cache, slots) = (Arc::new(HeaderCache::new(HEADER_CACHE_BYTES)), slots());
        cache.use_budget(Arc::clone(&budget));
        put(&cache, &slots, 1);
        assert_eq!(budget.reserved(), CHUNK, "a chunk");
        cache.forget((FILE, PageId(1)));
        assert_eq!(budget.reserved(), 0, "given back");
        let _all = budget.reserve(CHUNK.saturating_mul(4), "the rest").unwrap();
        put(&cache, &slots, 2);
        assert_eq!(cache.held(), (0, 0), "no room in the budget");
        assert!(slots[2].peek().unwrap().is_none());
    }

    /// Verifies: [DESIGN] RULES.md D3856, D3858, headers held. A
    /// reservation the budget would refuse takes back the headers the
    /// cache holds, those read longest ago first, and is granted. A cache
    /// whose own lock is held gives back none and does not wait.
    #[test]
    fn headers_give_back_what_a_reservation_lacks() {
        let budget = MemoryBudget::new(CHUNK.saturating_mul(4));
        let (cache, slots) = (Arc::new(HeaderCache::new(CHUNK.saturating_mul(2))), slots());
        cache.use_budget(Arc::clone(&budget));
        for page in 0..10_u64 {
            put(&cache, &slots, page);
        }
        let held = budget.reserved();
        assert!(held >= CHUNK, "headers reserved");
        let busy = cache.headers.lock().unwrap();
        assert_eq!(cache.give_back(CHUNK), 0, "busy");
        drop(busy);
        let sort = budget.reserve(CHUNK.saturating_mul(4).saturating_sub(held).saturating_add(1), "a sort").unwrap();
        assert!(budget.reserved() <= CHUNK.saturating_mul(4), "within the limit");
        assert!(cache.held().0 < held, "headers given back");
        assert!(slots[0].peek().unwrap().is_none(), "the one read longest ago first");
        drop(sort);
    }

    /// Verifies: [DESIGN] RULES.md R-ERR-4, D1090, headers held. A slot a
    /// panic poisoned while it was held is reported by a read, and by a
    /// look, with SQLCODE -910. A header put in it then is held and read,
    /// because a write replaces the whole of what the slot holds. Each
    /// fails if the poison is taken as a header not held (R-TEST-7).
    #[test]
    fn a_poisoned_slot_is_reported() {
        let (cache, slots) = (HeaderCache::new(HEADER_CACHE_BYTES), slots());
        let slot = &slots[1];
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _held = slot.group.write().unwrap();
            panic!("a panic holding the slot");
        }));
        assert!(panicked.is_err() && slot.group.is_poisoned());
        assert_eq!(slot.get().err().map(|e| e.code), Some(crate::error::Code::Api), "read");
        assert_eq!(slot.peek().err().map(|e| e.code), Some(crate::error::Code::Api), "looked at");
        put(&cache, &slots, 1);
        assert_eq!(slot.get().unwrap().map(|g| g.first), Some(1), "written again");
    }
}
