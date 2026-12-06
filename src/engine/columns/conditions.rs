//! \[DESIGN\] (RULES.md D3859) What a scan's condition was found to keep
//! of each frozen group, kept for the scans after that ask the same, so
//! they pass over the runs of rows it keeps none of without reading them.
//! It is a cache of predicates (Schmidt, Kohn, Leis, Neumann and others,
//! "Predicate Caching: Query-Driven Secondary Indexing for Cloud Data
//! Warehouses", SIGMOD 2024). A scan judges its condition of a group's runs
//! anyway, and what it found costs nothing more to keep. The next scan of
//! the same condition reads only the runs that kept a row.
//!
//! An entry is keyed by the group and the condition. The group is named by
//! its entry's generation, a number given each entry of a directory as it
//! is made, never given again while the process runs. A frozen group's
//! values never change while its entry lives. A change of one of its rows
//! goes to the table's tree, which the scan reads apart (`batches.rs`),
//! and a group written again, as a rewrite or a merge writes it, is a new
//! entry of a new generation. A table opened again, as a change of its
//! columns opens it, makes new entries too. So an entry can never say less
//! than the group holds, and a scan that uses it gives the rows a scan
//! without it gives. The condition is named by its conjuncts, each spelled
//! with its columns and constants, in an order of their own, so the same
//! condition written in another order is the same. A condition that holds
//! a sort's bound or a join's runtime filter, which change as a statement
//! runs, is not kept.
//!
//! An entry holds the runs of the group's positions that kept a row, the
//! runs of a vector each the scan judges. A run not among them keeps no
//! row. Only a group read whole is kept, none of whose rows the tree has
//! an entry for, so what the scan judged is what the group holds. It holds
//! too the order the group's summaries set its conjuncts in, so a scan
//! given its runs judges them in that order without reading the summaries.
//!
//! What it holds is reserved of the database's memory budget, and it gives
//! it back when a reservation the budget refuses asks (RULES.md D3858), so
//! it is the first to shrink. Past its bound, or asked, it gives up first
//! the entries not used since they were last passed over, as the headers'
//! cache does (`cache.rs`).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::hash::xxhash::{Xxh3Map, xxh3_64};
use crate::index::Probe;
use crate::memory::{MemoryBudget, Reservation, Yields};
use crate::storage::{Conjunct, Conjunction};
use crate::sync::lock_builtin;
use crate::value::Value;

/// \[DESIGN\] (RULES.md D3859) The most bytes a condition is spelled in
/// to be kept, 64 KiB. One longer, as of an IN of many thousands of
/// constants, costs more to spell and compare than most scans it would
/// save, so it is judged anew each time.
const SPELLED_MOST: usize = 1 << 16;

/// \[DESIGN\] (RULES.md D3859) The share of the memory budget the cache
/// may hold by default, as a divisor. An entry of a group saves the
/// reading of at least a page of each column its condition reads, a page
/// of 8 KiB by default, and of a condition of a few constants takes a few
/// hundred bytes, a sixteenth of the page or less. So a sixteenth of the
/// budget holds an entry for each page the budget could hold, more than
/// its scans could save reading. It gives back what it holds first when
/// the budget is short (RULES.md D3858).
pub const BUDGET_SHARE: usize = 16;

/// The value of EXECUTOR.CONDITION_CACHE_BYTES that says the bound is
/// `BUDGET_SHARE` of the budget.
pub const BY_BUDGET: i128 = -1;

/// \[DESIGN\] The bytes reserved of the budget at once, 1 MiB.
const CHUNK: usize = 1 << 20;

/// The most bytes it holds, given EXECUTOR.CONDITION_CACHE_BYTES `said`
/// and a budget of `budget` bytes.
pub fn bound(said: i128, budget: usize) -> usize {
    if said < 0 {
        return budget.checked_div(BUDGET_SHARE).unwrap_or(0);
    }
    usize::try_from(said).unwrap_or(usize::MAX)
}

/// \[DESIGN\] (RULES.md D3859) A condition as the cache names it, its
/// conjuncts spelled in an order of their own, and their hash.
#[derive(Debug, Clone)]
pub struct Asked {
    spelled: Arc<str>,
    hash: u64,
}

impl Asked {
    /// The name of `condition`, none if it holds a conjunct that changes
    /// as its statement runs, a sort's bound or a join's runtime filter, or
    /// a constant whose spelling may not tell it from another, or if it is
    /// spelled in more than `SPELLED_MOST` bytes.
    pub fn of(condition: &Conjunction) -> Option<Asked> {
        // A condition not kept is refused before any of it is spelled.
        if !condition.conjuncts().iter().all(steady) {
            return None;
        }
        let mut each = Vec::with_capacity(condition.conjuncts().len());
        let mut bytes = 0_usize;
        for c in condition.conjuncts() {
            let spelled = format!("{c:?}");
            bytes = bytes.saturating_add(spelled.len()).saturating_add(1);
            if bytes > SPELLED_MOST {
                return None;
            }
            each.push(spelled);
        }
        if each.is_empty() {
            return None;
        }
        each.sort_unstable();
        each.dedup();
        let spelled: Arc<str> = each.join("\u{1f}").into();
        let hash = xxh3_64(spelled.as_bytes());
        Some(Asked { spelled, hash })
    }
}

/// Whether `c` stays as it is while its statement runs, and each constant
/// of it is spelled whole, so two conjuncts spelled the same keep the same
/// rows.
fn steady(c: &Conjunct) -> bool {
    match c {
        Conjunct::Dynamic { .. } | Conjunct::Spans { .. } | Conjunct::Among { .. } => false,
        Conjunct::Any(each) => each.iter().all(steady),
        Conjunct::In { values, .. } | Conjunct::NotIn { values, .. } => values.iter().all(plain),
        Conjunct::Condition(c) => match &c.probe {
            Probe::Columns(each) => each.iter().all(|compared| plain(&compared.value)),
            Probe::Compare { value, .. } => plain(value),
            Probe::Prefix { equal, then } => equal.iter().all(plain) && then.as_ref().is_none_or(|(_, v)| plain(v)),
            Probe::Range { equal, low, high } => equal.iter().all(plain) && plain(&low.1) && plain(&high.1),
            // Judged true of every row by a scan, so their spelling keeps
            // nothing apart.
            Probe::All | Probe::Predicate { .. } | Probe::Xml(_) => true,
        },
        Conjunct::Null { .. } | Conjunct::Unpadded { .. } | Conjunct::Paired { .. } | Conjunct::Like { .. } => true,
    }
}

/// Whether `v` is spelled whole by its `Debug`, as a number, a string, a
/// binary string, a truth value, a datetime or an interval is, or a null.
fn plain(v: &Value) -> bool {
    match v {
        Value::Null
        | Value::Char(_)
        | Value::Exact(_)
        | Value::Approx(_)
        | Value::DecFloat(_)
        | Value::Binary(_)
        | Value::Bool(_)
        | Value::Datetime(_)
        | Value::Interval(_) => true,
        Value::Array(each) | Value::Multiset(each) | Value::Row(each) => each.iter().all(plain),
        Value::Lob(_) | Value::Structured(_) | Value::Reference(_) | Value::Json(_) | Value::Xml(_) | Value::Extension(_) => false,
    }
}

/// The runs of a group a scan found kept a row, as it noted them, and the
/// order its conjuncts were judged in, as `ConditionCache::put` takes them.
pub type Noted = (Vec<(u32, u32)>, Vec<usize>);

/// What a scan of a group kept of its condition.
#[derive(Debug, PartialEq, Eq)]
pub struct Kept {
    /// The runs of the group's positions that kept a row, each from its
    /// first to before its end, in order and apart.
    pub runs: Box<[(u32, u32)]>,
    /// The order its conjuncts were judged in, as the group's summaries
    /// set it (`scan::read_ordered`), which a scan the runs are given to
    /// judges them in too.
    pub order: Box<[usize]>,
}

/// An entry, its condition spelled, the runs, its bytes, when it was put,
/// and whether it was used since it was last passed over.
struct Held {
    spelled: Arc<str>,
    kept: Arc<Kept>,
    bytes: usize,
    tick: u64,
    used: bool,
}

/// What it holds, under its lock.
#[derive(Default)]
struct Entries {
    by_key: Xxh3Map<(u64, u64), Held>,
    /// The entries in the order they were put, or passed over, each with
    /// when it was put. One given up or put again since is passed by.
    queue: VecDeque<(u64, (u64, u64))>,
    bytes: usize,
    reserved: Option<Reservation>,
    tick: u64,
}

/// \[EXTENSION\] What the cache counted, as INFORMATION_SCHEMA.SERVER
/// shows it (RULES.md D3859).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConditionCounts {
    /// The groups a scan found an entry for.
    pub hits: u64,
    /// The groups a scan asked for and found none.
    pub misses: u64,
    /// The bytes it holds.
    pub bytes: u64,
}

/// \[DESIGN\] (RULES.md D3859) The conditions' cache of a database's
/// column store.
pub struct ConditionCache {
    entries: Mutex<Entries>,
    on: AtomicBool,
    most: AtomicUsize,
    budget: Mutex<Option<Arc<MemoryBudget>>>,
    hits: AtomicU64,
    misses: AtomicU64,
}

impl std::fmt::Debug for ConditionCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConditionCache").field("counts", &self.counts()).finish()
    }
}

impl Default for ConditionCache {
    fn default() -> ConditionCache {
        ConditionCache::new(bound(BY_BUDGET, crate::memory::DEFAULT_BUDGET))
    }
}

impl ConditionCache {
    /// A cache of `most` bytes at most, on, holding none yet.
    pub fn new(most: usize) -> ConditionCache {
        ConditionCache {
            entries: Mutex::default(),
            on: AtomicBool::new(true),
            most: AtomicUsize::new(most),
            budget: Mutex::new(None),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }

    /// Whether scans use it (EXECUTOR.CONDITION_CACHE).
    pub fn is_on(&self) -> bool {
        self.on.load(Ordering::Relaxed)
    }

    /// Makes it on or off, and `most` the bytes it holds at most, giving
    /// up entries until it holds no more. Off, it holds none.
    pub fn configure(&self, on: bool, most: usize) {
        self.on.store(on, Ordering::Relaxed);
        let most = if on { most } else { 0 };
        self.most.store(most, Ordering::Relaxed);
        let mut entries = lock_builtin(&self.entries);
        while entries.bytes > most && entries.oldest() {}
        entries.shrink();
    }

    /// Makes `budget` the one what it holds is reserved of, and registers
    /// it with the budget as one that gives back what it holds (RULES.md
    /// D3858). It is replaced whole.
    pub fn use_budget(self: &Arc<Self>, budget: Arc<MemoryBudget>) {
        let held: Arc<ConditionCache> = Arc::clone(self);
        let holder: Arc<dyn Yields> = held;
        budget.register_yielding(Arc::downgrade(&holder));
        *lock_builtin(&self.budget) = Some(budget);
    }

    /// What a scan kept of the condition `asked` of the group of
    /// generation `group`, if it holds it, counted as a hit or a miss.
    pub fn kept(&self, group: u64, asked: &Asked) -> Option<Arc<Kept>> {
        let found = {
            let mut entries = lock_builtin(&self.entries);
            entries.by_key.get_mut(&(group, asked.hash)).filter(|h| *h.spelled == *asked.spelled).map(|held| {
                held.used = true;
                Arc::clone(&held.kept)
            })
        };
        let count = if found.is_some() { &self.hits } else { &self.misses };
        count.fetch_add(1, Ordering::Relaxed);
        found
    }

    /// Holds `runs`, the runs of the group of generation `group` that kept
    /// a row of the condition `asked`, and `order`, the order its conjuncts
    /// were judged in, giving up others as it must. It is not held if it
    /// is off, or the budget has no room for it.
    pub fn put(&self, group: u64, asked: &Asked, (runs, order): Noted) {
        let kept = Arc::new(Kept { runs: joined(runs).into(), order: order.into() });
        let bytes = held_bytes(&kept, &asked.spelled);
        let most = self.most.load(Ordering::Relaxed);
        if !self.is_on() || bytes > most {
            return;
        }
        let budget = lock_builtin(&self.budget).clone();
        let mut entries = lock_builtin(&self.entries);
        entries.forget((group, asked.hash));
        while entries.bytes.saturating_add(bytes) > most && entries.oldest() {}
        let wanted = entries.bytes.saturating_add(bytes).div_ceil(CHUNK).saturating_mul(CHUNK);
        // A reservation refused asks the yielding holders, this cache among
        // them, which is busy and gives nothing (RULES.md D3858).
        if let Some(budget) = budget.filter(|_| entries.reserved.as_ref().map_or(0, Reservation::bytes) < wanted) {
            if let Some(held) = entries.reserved.as_mut() {
                if held.resize(wanted).is_err() {
                    return;
                }
            } else {
                let Ok(made) = budget.reserve(wanted, "the condition cache") else { return };
                entries.reserved = Some(made);
            }
        }
        let tick = entries.tick.saturating_add(1);
        entries.tick = tick;
        entries.bytes = entries.bytes.saturating_add(bytes);
        entries.queue.push_back((tick, (group, asked.hash)));
        entries.by_key.insert((group, asked.hash), Held { spelled: Arc::clone(&asked.spelled), kept, bytes, tick, used: false });
    }

    /// What it counted, and the bytes it holds.
    pub fn counts(&self) -> ConditionCounts {
        let bytes = u64::try_from(lock_builtin(&self.entries).bytes).unwrap_or(u64::MAX);
        ConditionCounts { hits: self.hits.load(Ordering::Relaxed), misses: self.misses.load(Ordering::Relaxed), bytes }
    }
}

impl Yields for ConditionCache {
    /// Gives up the entries used least lately until its reservation
    /// shrinks by `bytes`, or it holds none. Busy, it gives nothing.
    fn give_back(&self, bytes: usize) -> usize {
        let Ok(mut entries) = self.entries.try_lock() else { return 0 };
        let before = entries.reserved.as_ref().map_or(0, Reservation::bytes);
        let keep = before.saturating_sub(bytes);
        while entries.bytes > keep && entries.oldest() {}
        entries.shrink();
        before.saturating_sub(entries.reserved.as_ref().map_or(0, Reservation::bytes))
    }
}

impl Entries {
    /// Gives up the entry put longest ago of those not used since they
    /// were last passed over, each one used passed over once. It returns
    /// whether there was one to give up.
    fn oldest(&mut self) -> bool {
        let mut looks = self.queue.len().saturating_mul(2);
        while let Some((tick, key)) = self.queue.pop_front() {
            let Some(held) = self.by_key.get_mut(&key).filter(|h| h.tick == tick) else { continue };
            looks = looks.saturating_sub(1);
            if looks > 0 && std::mem::take(&mut held.used) {
                self.queue.push_back((tick, key));
                continue;
            }
            self.forget(key);
            return true;
        }
        false
    }

    /// Takes out the entry of `key`, if it holds one.
    fn forget(&mut self, key: (u64, u64)) {
        if let Some(held) = self.by_key.remove(&key) {
            self.bytes = self.bytes.saturating_sub(held.bytes);
        }
    }

    /// Gives back of its reservation what it no longer needs, whole chunks.
    fn shrink(&mut self) {
        let wanted = self.bytes.div_ceil(CHUNK).saturating_mul(CHUNK);
        if wanted == 0 {
            self.reserved = None;
            self.queue.clear();
        } else if let Some(held) = self.reserved.as_mut().filter(|r| r.bytes() > wanted) {
            // A reservation shrunk is never refused.
            let _ = held.resize(wanted);
        }
    }
}

/// The bytes an entry of `kept` takes, its condition `spelled` counted
/// whole, though entries of one condition share it.
fn held_bytes(kept: &Kept, spelled: &str) -> usize {
    let base = size_of::<Held>().saturating_add(size_of::<(u64, (u64, u64))>()).saturating_add(size_of::<(u64, u64)>());
    let own = size_of::<Kept>().saturating_add(size_of_val(&*kept.runs)).saturating_add(size_of_val(&*kept.order));
    base.saturating_add(own).saturating_add(spelled.len())
}

/// `runs`, in order, those that meet joined.
fn joined(runs: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::with_capacity(runs.len());
    for (from, to) in runs {
        match out.last_mut() {
            Some(last) if last.1 >= from => last.1 = last.1.max(to),
            _ => out.push((from, to)),
        }
    }
    out
}

#[cfg(test)]
mod tests;
