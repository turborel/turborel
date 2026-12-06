//! \[DESIGN\] The memory limit the database's budgets follow while it runs
//! (RULES.md D2960 to D2963, `memory/limit.rs`). The limit is read as the
//! settings are applied, and again each second by the job
//! `turborel-memory` while one is followed, so a container's limit raised
//! or lowered is taken within seconds. A change sets the defaults of
//! MEMORY.BUDGET_BYTES, STORAGE.POOL_BYTES, STORAGE.CACHE_BYTES,
//! MEMORY.WORK_BYTES and STORAGE.SYSTEM_CACHE_BYTES anew (RULES.md
//! D3701), and the settings are applied, the budget, the pools and the cache held
//! to the limit, grown or shrunk in place (`live.rs`).
//!
//! A limit that falls keeps the budget's limit before as a grace, under
//! which reservations are still granted until every transaction open as
//! it fell has ended. A statement under way then finishes, or spills as
//! its grant says, and never fails for memory that was just there. The
//! grace stands for every reservation from the fall until the settings of
//! the new limit are applied, and the budget takes its lower limit only
//! once the pools have shrunk and given back their share, so a statement
//! begun meanwhile is never refused for what the pools are about to give
//! back. Changes of the limit are followed one at a time. The
//! pools let go their clean frames past their new bound at once, and a
//! checkpoint is asked, which writes the dirty ones back so they go too.
//! The source is asked to give memory back to the system then, and each
//! second while a pool still lets frames go, and once after.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::super::background::WATCH;
use super::super::{Database, State};
use crate::diagnostics::Event;
use crate::error::Result;
use crate::memory::{
    CONNECTION_CHARGE, COPIES_CHARGE, Claim, Followed, LimitSource, MemoryShown, Reservation, SOURCE_NONE, SOURCE_SETTING, Sizes, applied,
    defaults_of, pool_beside,
};
use crate::settings::{
    self, MEMORY_BUDGET_BYTES, MEMORY_LIMIT_BYTES, MEMORY_WORK_BYTES, POOL_BYTES, STORAGE_CACHE_BYTES, SYSTEM_CACHE_BYTES, Settings,
};
use crate::sync::lock_builtin;
use crate::value::{Decimal, Value};

impl State {
    /// MEMORY.BUDGET_BYTES, STORAGE.POOL_BYTES and STORAGE.CACHE_BYTES as
    /// held to the limit followed (`memory::applied`).
    /// The pool is held to the connections and the yield too (RULES.md
    /// D3910, D3912).
    pub(crate) fn memory_sizes(&self) -> Sizes {
        let bytes = |key| settings::pool_bytes(self.settings.get(key));
        let budget = settings::budget_bytes(self.settings.get(MEMORY_BUDGET_BYTES));
        let limit = self.memory.followed().limit;
        let held = applied(limit, Sizes { budget, pool: bytes(POOL_BYTES), cache: bytes(STORAGE_CACHE_BYTES) });
        Sizes { pool: pool_beside(limit, held.budget, held.pool, self.sessions()), ..held }
    }

    /// The pool's or cache's bytes, `before` and `after`, as held to the
    /// limit followed under the budget's limit now, the pool held to the
    /// connections and the yield.
    pub(in crate::db) fn held_sizes(&self, before: usize, after: usize) -> (usize, usize) {
        let limit = self.memory.followed().limit;
        let held = applied(limit, Sizes { budget: self.memory.limit(), pool: before, cache: after });
        (pool_beside(limit, held.budget, held.pool, self.sessions()), held.cache)
    }

    /// The connections of a server counted in, whose floors and copies the
    /// pool is held beside, and the bytes it yields to the system's cache
    /// (RULES.md D3910, D3912).
    fn sessions(&self) -> (usize, usize) {
        (self.memory.connections(), self.memory.yielded())
    }

    /// The limit followed and what is sized of it now (RULES.md D2963).
    pub(crate) fn memory_shown(&self) -> MemoryShown {
        let memory = &self.memory;
        let (budget, reserved, grace) = (memory.limit(), memory.reserved(), memory.grace());
        let connections = memory.reserved_for(CONNECTION_CHARGE).saturating_add(memory.reserved_for(COPIES_CHARGE));
        let (pool, copies) = (self.memory_sizes().pool, memory.copies());
        MemoryShown { followed: memory.followed(), budget, reserved, grace, pool, connections, copies }
    }

    /// \[DESIGN\] Sets the defaults of MEMORY.BUDGET_BYTES,
    /// STORAGE.POOL_BYTES, STORAGE.CACHE_BYTES, MEMORY.WORK_BYTES and
    /// STORAGE.SYSTEM_CACHE_BYTES to their shares of the limit its budget
    /// follows now, or to the built-in defaults under none (RULES.md D2961,
    /// D3460, D3701). They are in no image nor log, so a state made again
    /// from the first opening takes them here, as the budget still follows
    /// its limit.
    ///
    /// # Errors
    ///
    /// As `Settings::set_default`.
    pub(in crate::db) fn follow_defaults(&mut self) -> Result<()> {
        let defaults = defaults_of(self.memory.followed().limit);
        self.settings.set_default(MEMORY_BUDGET_BYTES, &whole(defaults.budget))?;
        self.settings.set_default(POOL_BYTES, &whole(defaults.pool))?;
        self.settings.set_default(STORAGE_CACHE_BYTES, &whole(defaults.cache))?;
        self.settings.set_default(MEMORY_WORK_BYTES, &whole(defaults.work))?;
        self.settings.set_default(SYSTEM_CACHE_BYTES, &whole(defaults.system_cache))
    }

    /// Whether a buffer pool still lets frames past its bound go.
    fn pools_settling(&self) -> bool {
        self.pages.settling() || self.rekey.data().is_some_and(|(pool, _)| pool.settling())
    }
}

impl Database {
    /// \[DESIGN\] The bytes its memory budget allows, and those its buffer
    /// pools hold of it (RULES.md D38).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn memory(&self) -> Result<(usize, usize)> {
        let st = self.snapshot()?;
        Ok((st.memory.limit(), st.memory.reserved()))
    }

    /// \[DESIGN\] Its memory budget, which what holds memory on its behalf
    /// outside the core reserves of, as a replica's log and links do
    /// (RULES.md D38, D3300).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn memory_budget(&self) -> Result<Arc<crate::memory::MemoryBudget>> {
        Ok(Arc::clone(&self.snapshot()?.memory))
    }

    /// \[DESIGN\] Follows the memory limit `source` gives from now on, as a
    /// server follows its container's (RULES.md D2960). It is read at once
    /// and each second after, and MEMORY.LIMIT_BYTES set stands over it.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed; as applying the settings
    /// fails.
    pub fn follow_memory(&self, source: Arc<dyn LimitSource>) -> Result<()> {
        self.snapshot()?;
        self.background().follow.set_source(source);
        self.apply_settings()
    }

    /// \[DESIGN\] Admits a server's connection, its floor reserved of the
    /// budget, the copies of every connection's thread and then the pool
    /// giving way to it first (RULES.md D3910). Memory is given back once
    /// the copies fell.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed; -918 if the floor does not
    /// fit after the copies and the pool gave way.
    pub fn admit_connection(&self) -> Result<ConnectionCharge> {
        let budget = Arc::clone(&self.snapshot()?.memory);
        let pool_gives = || {
            // A failure leaves the floor refused.
            let _held = self.hold_pool();
        };
        let (floor, fell) = self.background().follow.admission.admit(&budget, &pool_gives)?;
        if fell {
            self.give_back();
        }
        Ok(ConnectionCharge { floor: Some(floor), db: self.clone() })
    }

    /// \[DESIGN\] Sizes the buffer pools as the settings and the
    /// connections counted in now hold them (RULES.md D2521, D3910).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed; -918 if the budget refuses
    /// a growth, which leaves the pools as they were.
    fn hold_pool(&self) -> Result<()> {
        let st = self.snapshot()?;
        let pool = st.memory_sizes().pool;
        st.pages.resize(pool)?;
        if let Some((data, _)) = st.rekey.data() {
            data.resize(pool)?;
        }
        Ok(())
    }

    /// \[DESIGN\] Gives `source` to a database before it opens, so it
    /// sizes its budget and its data file's pool of the limit `source`
    /// gives as it opens, and follows it once open, as the settings are
    /// applied (RULES.md D3913). A pool set past the built-in budget, but
    /// within half the budget of that limit, then opens.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn follow_memory_on_opening(&self, source: Arc<dyn LimitSource>) -> Result<()> {
        self.snapshot()?;
        self.background().follow.set_source(source);
        Ok(())
    }

    /// \[DESIGN\] The memory limit followed and what is sized of it now
    /// (RULES.md D2963).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn memory_followed(&self) -> Result<MemoryShown> {
        Ok(self.snapshot()?.memory_shown())
    }

    /// \[DESIGN\] Reads the memory limit again now, as the job
    /// `turborel-memory` does each second, and follows a change of it
    /// (RULES.md D2960, D2962).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed; as applying the settings
    /// fails.
    pub fn reread_memory(&self) -> Result<MemoryShown> {
        self.watch_memory()?;
        self.memory_followed()
    }

    /// The work of the job `turborel-memory`. It follows a change of the
    /// limit, or else settles what the last one left, and says to look
    /// again in `WATCH` while a limit is followed or a grace held. While the
    /// database is being opened again in place it leaves the limit to the
    /// opening, which applies the settings, and looks again after. A change
    /// MEMORY.LIMIT_BYTES makes, set or put back, it leaves to what changed
    /// the setting, which applies the settings next and tells the change
    /// before it returns (RULES.md D3323).
    pub(in crate::db) fn watch_memory(&self) -> Result<Option<Duration>> {
        if self.refuse_while_reopening().is_err() {
            return Ok(Some(WATCH));
        }
        let st = self.snapshot()?;
        let (read, followed) = (self.limit_read(&st), st.memory.followed());
        if read == followed {
            // In turn with a change another thread follows, so a grace it
            // holds for the while is not ended before it is settled.
            let _turn = self.background().follow.claim();
            let settled = self.snapshot()?;
            self.memory_settled(&settled);
        } else if read.source != SOURCE_SETTING && followed.source != SOURCE_SETTING {
            self.apply_settings()?;
        }
        let now = self.snapshot()?;
        let following = now.memory.followed().source != SOURCE_NONE || now.memory.grace() > 0;
        Ok(following.then_some(WATCH))
    }

    /// The limit as read now. It is MEMORY.LIMIT_BYTES where that is set,
    /// else the source's, shown as what bounds it (`LimitSource::bound`),
    /// else none. The source is asked with no lock held, as it is a
    /// plug-in (RULES.md R-ERR-4).
    fn limit_read(&self, st: &State) -> Followed {
        self.limit_of(&st.settings)
    }

    /// The limit as `limit_read` reads it, of the settings `values`.
    fn limit_of(&self, values: &Settings) -> Followed {
        let set = usize::try_from(values.integer(MEMORY_LIMIT_BYTES)).unwrap_or(0);
        if set > 0 {
            return Followed { limit: Some(set), source: SOURCE_SETTING, refused: None };
        }
        let Some(source) = self.background().follow.source() else { return Followed::default() };
        match source.bound() {
            Ok((limit, kind)) => Followed { limit, source: kind, refused: None },
            Err(e) => Followed { limit: None, source: source.kind(), refused: Some(e.msg) },
        }
    }

    /// \[DESIGN\] Sets the budget of `st` a database opening is sized at,
    /// and gives its data file's pool, before the pool is reserved and the
    /// limit followed. It is the limit `values` and the source give now,
    /// the defaults that follow it for what `values` leave unset, each held
    /// to the limit, and the pool beside the connections and the yield, as
    /// the settings applied once it is open size them (RULES.md D2961,
    /// D3912, D3913). Sized of the built-in budget instead, a pool set of the
    /// limit could not open.
    ///
    /// # Errors
    ///
    /// As a default cannot be set.
    pub(in crate::db) fn opening_sizes(&self, st: &State, values: &Settings) -> Result<usize> {
        let limit = self.limit_of(values).limit;
        let defaults = defaults_of(limit);
        let mut sized = values.clone();
        sized.set_default(MEMORY_BUDGET_BYTES, &whole(defaults.budget))?;
        sized.set_default(POOL_BYTES, &whole(defaults.pool))?;
        let set = Sizes {
            budget: settings::budget_bytes(sized.get(MEMORY_BUDGET_BYTES)),
            pool: settings::pool_bytes(sized.get(POOL_BYTES)),
            cache: 0,
        };
        let held = applied(limit, set);
        st.memory.set_limit(held.budget);
        Ok(pool_beside(limit, held.budget, held.pool, (st.memory.connections(), st.memory.yielded())))
    }

    /// Follows the limit read now, as the settings are applied. If it
    /// changed, the defaults that follow it are set, and if it fell, the
    /// budget's limit before is held as a grace (`hold_grace`). It gives
    /// whether it changed, and if so whether it fell, with its claim,
    /// held until the settings are applied and the change told. The claim
    /// is taken before the limit is read, in turn with any other thread's,
    /// so a change is read only once the one before is applied (RULES.md
    /// D3324, D3480).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub(super) fn follow_limit(&self) -> Result<(Option<bool>, Claim<'_>)> {
        #[cfg(feature = "test-hooks")]
        hook::before();
        let claim = self.background().follow.claim();
        let st = self.snapshot()?;
        let now = self.limit_read(&st);
        let was = st.memory.follow(now.clone());
        if now == was {
            return Ok((None, claim));
        }
        #[cfg(feature = "test-hooks")]
        hook::claimed();
        let fell = now.fell_from(&was);
        if fell {
            self.hold_grace(&st);
        }
        if now.limit != was.limit {
            self.change(State::follow_defaults)?;
        }
        Ok((Some(fell), claim))
    }

    /// What follows a change of the limit once the settings are applied.
    /// It is told, and the job asked for, which reads the limit again each
    /// second. If the limit fell, a checkpoint is asked, which writes the
    /// pools' dirty frames back so they are let go, and memory is given
    /// back.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub(super) fn limit_moved(&self, moved: Option<bool>) -> Result<()> {
        let Some(fell) = moved else { return Ok(()) };
        let st = self.snapshot()?;
        let shown = st.memory_shown();
        let bytes = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
        let (followed, budget, pool) = (shown.followed, bytes(shown.budget), bytes(shown.pool));
        let (limit, source) = (followed.limit.map(bytes), followed.source.to_owned());
        let work = bytes(settings::work_bytes(st.settings.get(MEMORY_WORK_BYTES)));
        let system_cache = u64::try_from(st.settings.integer(SYSTEM_CACHE_BYTES)).unwrap_or(0);
        self.emit(&Event::MemoryLimit { limit, source, budget, pool, work, system_cache, refused: followed.refused });
        self.request_memory_watch();
        if fell {
            self.request_checkpoint();
            self.background().follow.settling.store(true, Ordering::Release);
            self.give_back();
        }
        Ok(())
    }

    /// \[DESIGN\] Holds the budget's limit before as a grace as the limit
    /// falls, for every reservation until the settings sized of the new
    /// limit are applied, when `settle_grace` keeps it for the transactions
    /// open then. A grace held before ends first unless a transaction it
    /// was held for is still open, so a fall keeps the limit just before it
    /// (RULES.md D2962, D3326, D3480).
    fn hold_grace(&self, st: &State) {
        let mut held = lock_builtin(&self.background().follow.held_for);
        held.retain(|&tx| st.tx.stop_of(tx).is_some());
        if held.is_empty() {
            st.memory.end_grace();
        }
        st.memory.hold_grace(st.memory.limit());
    }

    /// \[DESIGN\] Keeps the grace a fall held for the transactions open now
    /// that its settings are applied, with those of a fall before still
    /// open. A transaction begun while they were applied reserved under
    /// the grace, so it is among them. With none open the grace ends
    /// (RULES.md D2962, D3326, D3480).
    pub(super) fn settle_grace(&self, st: &State) {
        let mut held = lock_builtin(&self.background().follow.held_for);
        held.retain(|&tx| st.tx.stop_of(tx).is_some());
        let fresh: Vec<_> = st.tx.open().into_iter().filter(|tx| !held.contains(tx)).collect();
        held.extend(fresh);
        if held.is_empty() {
            st.memory.end_grace();
        }
    }

    /// Settles what the last fall of the limit left. Its grace ends once
    /// every transaction open as it fell has ended. The pool's yield is
    /// stepped (RULES.md D3912). Memory is given back while a pool lets
    /// frames go, and once after.
    fn memory_settled(&self, st: &State) {
        let follow = &self.background().follow;
        if st.memory.grace() > 0 {
            let mut held = lock_builtin(&follow.held_for);
            held.retain(|&tx| st.tx.stop_of(tx).is_some());
            if held.is_empty() {
                st.memory.end_grace();
            }
        }
        self.yield_to_pressure(st);
        let settling = st.pools_settling();
        let was = follow.settling.swap(settling, Ordering::AcqRel);
        if was || settling {
            self.give_back();
        }
    }

    /// \[DESIGN\] Steps what the pool yields to the system's cache on the
    /// stall the source reads now, and holds the pool and the connections'
    /// copies to it and to the connections counted in when the pool's
    /// bound moves (RULES.md D3912). Only a limit read of the source
    /// yields, as the stall is of the group whose limit that is. A limit
    /// set is the operator's word on what the process holds, and the
    /// group's stall may be of others. The copies are sized again of what
    /// the pool's new size leaves free.
    fn yield_to_pressure(&self, st: &State) {
        let follow = &self.background().follow;
        let followed = st.memory.followed();
        let read = followed.limit.is_some() && followed.source != SOURCE_SETTING;
        let stalled = follow.source().filter(|_| read).and_then(|s| s.stalled());
        follow.yielding.step(&st.memory, stalled, std::time::Instant::now());
        let pool = st.memory_sizes().pool;
        if follow.pool_held.swap(pool, Ordering::AcqRel) != pool {
            if self.hold_pool().is_err() {
                // A growth the budget refuses is tried again next second.
                follow.pool_held.store(0, Ordering::Release);
            }
            follow.admission.resize(&st.memory);
        }
    }

    /// Asks the source to give memory back, if one was given.
    fn give_back(&self) {
        if let Some(source) = self.background().follow.source() {
            source.give_back();
        }
    }
}

/// \[DESIGN\] A test's hooks, each run once by this thread as it next
/// follows the limit (RULES.md D3323, D3324, D3480). One runs after a
/// setting changed and before the limit is read, so a test does there what
/// the job would. Another runs once a change is claimed and before it is
/// applied, so a test reads the limit meanwhile on another thread. The
/// last runs as the settings are applied, the budget sized and the pools
/// not yet, so a test reserves there as a statement would.
#[cfg(feature = "test-hooks")]
pub mod hook {
    use std::cell::RefCell;

    /// A hook a thread runs once.
    type Hook = RefCell<Option<Box<dyn FnOnce()>>>;

    thread_local! {
        /// The hook this thread runs as it next follows the limit.
        static BEFORE: Hook = RefCell::new(None);
        /// The hook this thread runs as it next claims a change.
        static CLAIMED: Hook = RefCell::new(None);
        /// The hook this thread runs as its pools next take their sizes.
        static POOLS: Hook = RefCell::new(None);
    }

    /// Runs `hook` once as this thread next follows the limit.
    pub fn before_following(hook: Box<dyn FnOnce()>) {
        BEFORE.with(|next| *next.borrow_mut() = Some(hook));
    }

    /// Runs `hook` once as this thread next claims a change of the limit.
    pub fn once_claimed(hook: Box<dyn FnOnce()>) {
        CLAIMED.with(|next| *next.borrow_mut() = Some(hook));
    }

    /// Runs `hook` once as this thread next applies the settings, before
    /// the pools take their sizes.
    pub fn before_pools(hook: Box<dyn FnOnce()>) {
        POOLS.with(|next| *next.borrow_mut() = Some(hook));
    }

    /// Runs the hook of `which` this thread was given, if any, taken first
    /// so the hook may follow the limit itself.
    fn run(which: &'static std::thread::LocalKey<Hook>) {
        let hook = which.with(|next| next.borrow_mut().take());
        if let Some(hook) = hook {
            hook();
        }
    }

    /// Runs the hook given to run before following.
    pub(super) fn before() {
        run(&BEFORE);
    }

    /// Runs the hook given to run once a change is claimed.
    pub(super) fn claimed() {
        run(&CLAIMED);
    }

    /// Runs the hook given to run before the pools take their sizes.
    pub(in crate::db) fn pools() {
        run(&POOLS);
    }
}

/// The value of the whole number `n`.
fn whole(n: usize) -> Value {
    Value::Exact(Decimal::new(i128::try_from(n).unwrap_or(i128::MAX), 0))
}

/// \[DESIGN\] A connection admitted, its floor held until it is dropped
/// (`Database::admit_connection`, RULES.md D3910). The copies of the connections left
/// are sized again as it is.
pub struct ConnectionCharge {
    floor: Option<Reservation>,
    db: Database,
}

impl ConnectionCharge {
    /// The bytes of its floor.
    pub fn bytes(&self) -> usize {
        self.floor.as_ref().map_or(0, Reservation::bytes)
    }
}

impl Drop for ConnectionCharge {
    fn drop(&mut self) {
        drop(self.floor.take());
        let Ok(st) = self.db.snapshot() else { return };
        let pool_grows = || {
            // A growth refused now is tried again as the next one leaves.
            let _held = self.db.hold_pool();
        };
        self.db.background().follow.admission.leave(&st.memory, &pool_grows);
    }
}
