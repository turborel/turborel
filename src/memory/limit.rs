//! \[DESIGN\] The memory limit a database's budgets follow while it runs
//! (RULES.md D2960, D2961). A limit is read of a source a program gives
//! (`LimitSource`), or is MEMORY.LIMIT_BYTES where that is set, which
//! stands over any source. A container's limit is the least of the
//! process's control group's and its parents', version 2's `memory.max`
//! or version 1's `memory.limit_in_bytes`, mounted where systems mount
//! them, `/sys/fs/cgroup` (`Contained`). Elsewhere than Linux that limit
//! cannot be read, and asking for it is refused, as it is where the
//! process's groups name neither. A machine's limit is the least of its
//! container's and its physical memory (`machine.rs`, RULES.md D3700).
//!
//! What follows the limit is sized here (RULES.md D2961, D3701). The
//! budget's default is three quarters of it and the buffer pool's a third
//! of the budget, a quarter of the limit. A store's cache's is a sixth
//! of the budget, a sort's or a join's work area's a sixteenth, and the
//! system's cache the planner prices is what the budget leaves of the
//! limit. A value set stands over a default, but is held to what the
//! limit allows. The budget to three quarters of the limit, and a pool or
//! cache to half the budget, so the budget's reservations fit the limit
//! and leave room for what reserves nothing.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, RwLock};
use std::thread::ThreadId;

use crate::error::{Code, Result, SqlError};
use crate::txn::TxId;

/// The words a limit's source is shown by (`LimitSource::kind`).
/// MEMORY.LIMIT_BYTES set.
pub const SOURCE_SETTING: &str = "SETTING";
/// See `SOURCE_SETTING`. The container's limit (`Contained`), or a
/// machine's where its container's is the least (`Machine`).
pub const SOURCE_CONTAINER: &str = "CONTAINER";
/// See `SOURCE_SETTING`. The machine's physical memory, where it is less
/// than any container's limit (`Machine`, RULES.md D3700).
pub const SOURCE_MEMORY: &str = "MEMORY";
/// See `SOURCE_SETTING`. A limit a program gives (`GivenLimit`), and the
/// kind of a source that names none.
pub const SOURCE_PROGRAM: &str = "PROGRAM";
/// See `SOURCE_SETTING`. No limit is followed.
pub const SOURCE_NONE: &str = "NONE";

/// \[DESIGN\] Where systems mount the control groups.
const CGROUP_ROOT: &str = "/sys/fs/cgroup";
/// The control groups of the process.
const CGROUPS: &str = "/proc/self/cgroup";
/// What begins the line of version 2's group in `CGROUPS`, its hierarchy
/// 0 and no controllers named.
const V2_LINE: &str = "0::";
/// Version 2's limit of a group's memory, in bytes, or `max`.
const MEMORY_MAX: &str = "memory.max";
/// Version 2's limit of none.
const NO_LIMIT: &str = "max";
/// Version 1's controller of memory, as a group's line names it, and the
/// directory its hierarchy is mounted at under `CGROUP_ROOT`.
const MEMORY_CONTROLLER: &str = "memory";
/// Version 1's limit of a group's memory, in bytes (RULES.md D3700).
const V1_LIMIT: &str = "memory.limit_in_bytes";
/// \[DESIGN\] Version 1 writes its page counter's most, a page short of
/// 2^63 bytes, for no limit. Any number from 2^62 on is taken so, as no
/// machine has that memory.
const V1_NONE: usize = 1 << 62;
/// \[DESIGN\] The most parents of a control group walked, past any
/// system's depth (R-CF-6).
const MOST_DEPTH: usize = 64;

/// \[DESIGN\] The budget's share of the limit, three parts in four. The
/// budget counts the pools, work areas, caches and connections, not the
/// program's code, its own threads, its log's buffers or what the
/// allocator holds apart, measured at an eighth of the limit, nor the
/// system's cache of its files, the other eighth (RULES.md D2961, D3910).
const BUDGET_PARTS: usize = 3;
/// See `BUDGET_PARTS`.
const LIMIT_PARTS: usize = 4;
/// \[DESIGN\] The default pool is a third of the budget, a quarter of the
/// limit (RULES.md D3701). A pool that holds the working set beat an
/// eighth of the budget by a quarter to a half on transactions served from
/// the system's cache, rising all the way to a quarter of the machine's
/// memory, and a quarter left the system's cache room on a machine of
/// 512 MB.
const POOL_BUDGET_PART: usize = 3;
/// \[DESIGN\] The default cache of a store is a sixth of the budget, what
/// the pool's third and the half eight operators' work areas take leave
/// (RULES.md D3701, D3910). A database not kept on a store has no such
/// cache, and the sixth is the room of its connections' copies.
const CACHE_PART: usize = 6;
/// \[DESIGN\] The default MEMORY.WORK_BYTES is a sixteenth of the budget,
/// at most `spill::DEFAULT_WORK_MEMORY` (RULES.md D3701). Eight operators
/// at that hold half the budget, which with the pool's third leaves a
/// sixth for the caches and a session's temporary tables.
const WORK_PART: usize = 16;
/// \[DESIGN\] A pool or cache set is held to half the budget it follows.
/// The work grants share half of what standing reservations leave (D683),
/// and the cap halves the budget once more between what stands and what
/// does not. A pool at half leaves the grants a quarter, four work areas
/// at their default sixteenth (D3701). It is that halving, not a measured
/// value.
const POOL_CAP_PART: usize = 2;
/// The least MEMORY.BUDGET_BYTES takes, which the budget follows a limit
/// down to. The pool's and the cache's shares of it are then above the
/// least their settings take.
const LEAST_BUDGET: usize = 1 << 20;

/// \[DESIGN\] What gives the memory limit a database follows (RULES.md
/// D2960). It is an extension point.
///
/// Its contract (RULES.md R-SAFE-3) is this. `limit` returns soon, as it
/// is asked about once a second, from the database's job
/// `turborel-memory`, with no lock of the database held. It never calls
/// back into the database. `give_back` returns to the system what the
/// process freed and holds still, as an allocator purges, and is asked
/// after the limit falls and as the pools let their frames go.
pub trait LimitSource: Send + Sync {
    /// The bytes the process may hold now, or none for no limit.
    ///
    /// # Errors
    ///
    /// Why the limit cannot be read.
    fn limit(&self) -> Result<Option<usize>>;
    /// The word it is shown by, `SOURCE_PROGRAM` by default.
    fn kind(&self) -> &'static str {
        SOURCE_PROGRAM
    }
    /// The limit, with the word of what bounds it now, as a source of
    /// several bounds tells which is the least (`Machine`, RULES.md
    /// D3700). By default it is `limit` with `kind`.
    ///
    /// # Errors
    ///
    /// Why the limit cannot be read.
    fn bound(&self) -> Result<(Option<usize>, &'static str)> {
        Ok((self.limit()?, self.kind()))
    }
    /// Gives back to the system what the process freed. By default it does
    /// nothing.
    fn give_back(&self) {}
    /// The microseconds the process's group has stalled on memory since
    /// the system started, which the pool yields to (RULES.md D3912), or
    /// none where it is not told. By default none.
    fn stalled(&self) -> Option<u64> {
        None
    }
}

/// \[DESIGN\] The container's limit, the least of version 2's
/// `memory.max` and version 1's `memory.limit_in_bytes` on Linux
/// (`contained`).
#[derive(Debug, Clone, Copy, Default)]
pub struct Contained;

impl LimitSource for Contained {
    fn limit(&self) -> Result<Option<usize>> {
        contained()
    }

    fn kind(&self) -> &'static str {
        SOURCE_CONTAINER
    }

    fn stalled(&self) -> Option<u64> {
        pressure::stalled()
    }
}

/// \[DESIGN\] A limit a program gives and changes as it likes, as one that
/// manages its own memory does. It counts the times it was asked to give
/// memory back.
#[derive(Debug, Default)]
pub struct GivenLimit {
    /// The limit, 0 for none.
    bytes: AtomicUsize,
    given_back: AtomicUsize,
}

impl GivenLimit {
    /// A limit of `bytes`, or none.
    pub fn new(bytes: Option<usize>) -> GivenLimit {
        let given = GivenLimit::default();
        given.set(bytes);
        given
    }

    /// Makes `bytes` the limit, or none, from the next asking on. A limit
    /// of 0 is one byte.
    pub fn set(&self, bytes: Option<usize>) {
        self.bytes.store(bytes.map_or(0, |b| b.max(1)), Ordering::Release);
    }

    /// The times it was asked to give memory back.
    pub fn given_back(&self) -> usize {
        self.given_back.load(Ordering::Acquire)
    }
}

impl LimitSource for GivenLimit {
    fn limit(&self) -> Result<Option<usize>> {
        Ok(Some(self.bytes.load(Ordering::Acquire)).filter(|&b| b > 0))
    }

    fn give_back(&self) {
        self.given_back.fetch_add(1, Ordering::AcqRel);
    }
}

/// \[DESIGN\] The limit a database follows, where it is read from, and
/// why it could not be, as last read (RULES.md D2960).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Followed {
    /// The bytes the process may hold, or none for no limit.
    pub limit: Option<usize>,
    /// Where it is read from, `SOURCE_SETTING`, `SOURCE_NONE` or the
    /// kind of the source given.
    pub source: &'static str,
    /// Why the source could not give it, if it could not.
    pub refused: Option<String>,
}

impl Default for Followed {
    fn default() -> Self {
        Followed { limit: None, source: SOURCE_NONE, refused: None }
    }
}

impl Followed {
    /// Whether its limit is below `before`'s, none being no limit.
    pub(crate) fn fell_from(&self, before: &Followed) -> bool {
        match (self.limit, before.limit) {
            (Some(now), Some(was)) => now < was,
            (Some(_), None) => true,
            (None, Some(_) | None) => false,
        }
    }
}

/// \[DESIGN\] The memory limit a database follows and what is sized of
/// it now, as INFORMATION_SCHEMA.SERVER shows them (RULES.md D2963).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryShown {
    /// The limit, where it is read from, and why it could not be.
    pub followed: Followed,
    /// The budget's limit, MEMORY.BUDGET_BYTES as held to the limit.
    pub budget: usize,
    /// The bytes reserved of the budget.
    pub reserved: usize,
    /// The budget's limit before it fell, held for the transactions open
    /// then, 0 for none (`MemoryBudget::grace`).
    pub grace: usize,
    /// The buffer pool's bytes, STORAGE.POOL_BYTES as held to the limit.
    pub pool: usize,
    /// The bytes the connections' floors and copies hold of the budget
    /// (RULES.md D3910).
    pub connections: usize,
    /// The copies of pages each connection's thread may keep now.
    pub copies: usize,
}

/// What follows a database's memory limit while it runs, kept with its
/// background work, as the job `turborel-memory` reads it.
#[derive(Default)]
pub(crate) struct Follow {
    /// The source a program gave, if any.
    source: RwLock<Option<Arc<dyn LimitSource>>>,
    /// The transactions open as the limit last fell, until each has ended
    /// (RULES.md D2962).
    pub(crate) held_for: Mutex<Vec<TxId>>,
    /// Whether a pool let frames go at the last look, so memory is given
    /// back once more after.
    pub(crate) settling: AtomicBool,
    /// The threads following the limit now, each until it has applied the
    /// settings and told a change, one at a time but for a thread's own
    /// claims again (RULES.md D3324, D3480).
    claims: Mutex<Vec<ThreadId>>,
    /// Told as a claim ends.
    ended: Condvar,
    /// What admits a server's connections (RULES.md D3910).
    pub(crate) admission: Admission,
    /// What the pool yields to the system's cache (RULES.md D3912).
    pub(crate) yielding: Yielding,
    /// The pool's bytes as last held to the connections and the yield.
    pub(crate) pool_held: AtomicUsize,
}

/// \[DESIGN\] A thread's claim to follow the limit, ended as it is
/// dropped (RULES.md D3324).
pub(crate) struct Claim<'a>(&'a Follow);

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let me = std::thread::current().id();
        let mut claims = self.0.claims.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(at) = claims.iter().position(|t| *t == me) {
            claims.swap_remove(at);
        }
        self.0.ended.notify_all();
    }
}

impl Follow {
    /// The source given, if any, its lock let go.
    pub(crate) fn source(&self) -> Option<Arc<dyn LimitSource>> {
        self.source.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Makes `source` the one followed.
    pub(crate) fn set_source(&self, source: Arc<dyn LimitSource>) {
        *self.source.write().unwrap_or_else(PoisonError::into_inner) = Some(source);
    }

    /// \[DESIGN\] This thread's claim to follow the limit, held until the
    /// settings are applied and a change told, or a fall settled. It waits
    /// first until no other thread holds a claim, so one change is sized,
    /// applied and told before the next is read, and what finds the limit
    /// already followed sees it applied and told (RULES.md D3324, D3480).
    /// A claim of this thread's own, as a plug-in told the settings sets
    /// one again, is not waited for. No lock is held while a claim's
    /// settings are applied, as they reach plug-ins (RULES.md R-ERR-4).
    pub(crate) fn claim(&self) -> Claim<'_> {
        let me = std::thread::current().id();
        let mut claims = self.claims.lock().unwrap_or_else(PoisonError::into_inner);
        while claims.iter().any(|t| *t != me) {
            claims = self.ended.wait(claims).unwrap_or_else(PoisonError::into_inner);
        }
        claims.push(me);
        Claim(self)
    }
}

/// What is sized of the limit followed, in bytes (`applied`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sizes {
    /// The budget's limit.
    pub(crate) budget: usize,
    /// The buffer pool's.
    pub(crate) pool: usize,
    /// A store's cache's.
    pub(crate) cache: usize,
}

/// A work area's default share of `budget`, a sixteenth (RULES.md D3701).
fn work_share(budget: usize) -> usize {
    budget.checked_div(WORK_PART).unwrap_or(0)
}

/// The budget's share of `limit`, at least `LEAST_BUDGET`.
pub(super) fn budget_of(limit: usize) -> usize {
    limit.checked_div(LIMIT_PARTS).unwrap_or(0).saturating_mul(BUDGET_PARTS).max(LEAST_BUDGET)
}

/// The defaults that follow a limit, in bytes (`defaults_of`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Defaults {
    /// MEMORY.BUDGET_BYTES's.
    pub(crate) budget: usize,
    /// STORAGE.POOL_BYTES's.
    pub(crate) pool: usize,
    /// STORAGE.CACHE_BYTES's.
    pub(crate) cache: usize,
    /// MEMORY.WORK_BYTES's.
    pub(crate) work: usize,
    /// STORAGE.SYSTEM_CACHE_BYTES's.
    pub(crate) system_cache: usize,
}

/// The defaults of MEMORY.BUDGET_BYTES, STORAGE.POOL_BYTES,
/// STORAGE.CACHE_BYTES, MEMORY.WORK_BYTES and STORAGE.SYSTEM_CACHE_BYTES
/// under `limit`, or their own for none, as the module says.
pub(crate) fn defaults_of(limit: Option<usize>) -> Defaults {
    let Some(limit) = limit else {
        let system_cache = usize::try_from(crate::engine::rows::SYSTEM_CACHE_BYTES).unwrap_or(usize::MAX);
        let pool = crate::db::POOL_BYTES;
        return Defaults { budget: super::DEFAULT_BUDGET, pool, cache: pool, work: crate::spill::DEFAULT_WORK_MEMORY, system_cache };
    };
    let budget = budget_of(limit);
    let part = |n: usize| budget.checked_div(n).unwrap_or(0);
    let work = work_share(budget).min(crate::spill::DEFAULT_WORK_MEMORY);
    Defaults { budget, pool: part(POOL_BUDGET_PART), cache: part(CACHE_PART), work, system_cache: limit.saturating_sub(budget) }
}

/// The sizes `set`, the budget's, the pool's and the cache's values, are
/// held to under `limit`, as the module says. Under none they are as set.
pub(crate) fn applied(limit: Option<usize>, set: Sizes) -> Sizes {
    let Some(limit) = limit else { return set };
    let budget = set.budget.min(budget_of(limit));
    let cap = budget.checked_div(POOL_CAP_PART).unwrap_or(0);
    Sizes { budget, pool: set.pool.min(cap), cache: set.cache.min(cap) }
}

/// \[DESIGN\] The container's memory limit, as the module says, or none
/// if neither its group nor any parent has one.
///
/// # Errors
///
/// SQLCODE -900 off Linux, or where the process's groups cannot be read
/// or name neither version's.
pub fn contained() -> Result<Option<usize>> {
    if !cfg!(target_os = "linux") {
        return Err(refused("the container's memory limit is read of the control groups, which only Linux has"));
    }
    let read = |path: &str| std::fs::read_to_string(path).ok();
    let groups = read(CGROUPS).ok_or_else(|| refused("the process's control groups cannot be read"))?;
    limit_of(&groups, &read)
}

/// The least limit of the groups `groups` names, version 2's group and
/// version 1's group of memory, and of each of their parents, read by
/// `read`, if any (RULES.md D3700).
///
/// # Errors
///
/// SQLCODE -900 if `groups` names neither.
fn limit_of(groups: &str, read: &dyn Fn(&str) -> Option<String>) -> Result<Option<usize>> {
    let mut named = false;
    let mut least: Option<usize> = None;
    for line in groups.lines() {
        let mut parts = line.splitn(3, ':');
        let (Some(_), Some(controllers), Some(path)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let (base, file) = if line.starts_with(V2_LINE) {
            (CGROUP_ROOT.to_owned(), MEMORY_MAX)
        } else if controllers.split(',').any(|c| c == MEMORY_CONTROLLER) {
            (format!("{CGROUP_ROOT}/{MEMORY_CONTROLLER}"), V1_LIMIT)
        } else {
            continue;
        };
        named = true;
        least = least.into_iter().chain(walked((&base, file), path, read)).min();
    }
    if !named {
        return Err(refused("the process is in no control group whose memory limit can be read"));
    }
    Ok(least)
}

/// The least limit in `file` of the group at `path` under `base` and of
/// each of its parents, read by `read`, if any.
fn walked((base, file): (&str, &str), path: &str, read: &dyn Fn(&str) -> Option<String>) -> Option<usize> {
    let mut least: Option<usize> = None;
    let mut at = path.trim().trim_end_matches('/').to_owned();
    for _ in 0..MOST_DEPTH {
        least = least.into_iter().chain(read(&format!("{base}{at}/{file}")).and_then(|t| bytes_of(&t))).min();
        let Some(cut) = at.rfind('/') else { break };
        at.truncate(cut);
    }
    least
}

/// The bytes a `memory.max` or `memory.limit_in_bytes` holds, none for
/// `max`, version 1's none or what is no number.
fn bytes_of(text: &str) -> Option<usize> {
    Some(text.trim()).filter(|t| *t != NO_LIMIT)?.parse().ok().filter(|&n| n < V1_NONE)
}

/// A refusal to read the limit, for `why` (SQLCODE -900).
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Unsupported, format!("[DESIGN] RULES.md D2960: {why}; MEMORY.LIMIT_BYTES gives a limit in its place"))
}

mod connections;
mod machine;
mod pressure;

pub(crate) use connections::{Admission, pool_beside};
pub use connections::{CONNECTION_CHARGE, COPIES_CHARGE, COPY_BYTES, FLOOR_BYTES, SESSION_BYTES};
pub use machine::Machine;
pub use pressure::YIELD_CHARGE;
pub(crate) use pressure::Yielding;

#[cfg(test)]
mod tests;
