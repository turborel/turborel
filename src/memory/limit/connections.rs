//! \[DESIGN\] The memory a server's connections take, charged against the
//! budget of the database each logs in to (RULES.md D3910). The budget
//! counts what the server allocates, so the process stays under the limit
//! it follows. A connection is charged in two parts.
//!
//! Its floor is what it holds however little it does, its session, its
//! buffers and its thread's stack and allocator cache, 512 KiB as measured.
//! It is reserved as the connection logs in and held until it ends.
//!
//! The copies of pages its thread keeps (D502, D858) are elastic. They
//! speed its reads but are not needed for them. Every connection's thread
//! may keep the same number of copies, and the copies of a database's
//! connections are one reservation, that number of 8 KiB pages for each.
//! The floors stand as the pools do, and the work grants share half of
//! what the standing reservations leave (D683). The copies take what is
//! free of the other half, up to the most a thread keeps. The number is
//! sized again as each connection comes and goes. A thread holding more
//! drops the rest at its next read.
//!
//! The pool keeps the share of itself the budget keeps once the most each
//! connection may hold is taken off, down to one work area's share of the
//! budget (D3701, D3912). A login whose floor does not fit takes room from
//! the copies first, then from the pool, held to the connections then.
//! Only a floor that fits after both is refused. Brown, Carey and Livny, "Managing
//! Memory to Meet Multiclass Workload Response Time Goals", VLDB 1993, and
//! Davison and Graefe, "Dynamic Resource Brokering for Multi-User Query
//! Execution", SIGMOD 1995, broker memory between consumers the same way,
//! an elastic share shrunk for what each must have, and admission refused
//! only past that.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::engine::tree::leaves::MOST_COPIES;
#[cfg(not(test))]
use crate::engine::tree::leaves::keep_copies;
use crate::error::Result;
use crate::memory::{MemoryBudget, Reservation};
use crate::sync::lock_builtin;

/// \[DESIGN\] The bytes a connection holds however little it does, its
/// floor, as measured (RULES.md D3910). With 256 connections each held
/// 237 KiB idle, and 323 KiB more once its thread ran a few reads, of
/// which the six or so copies those reads keep are 48 KiB. 237 and 275
/// make 512.
pub const FLOOR_BYTES: usize = 512 << 10_u32;
/// \[DESIGN\] The bytes a copy of a page is charged, a page of the default
/// size.
pub const COPY_BYTES: usize = 8 << 10_u32;
/// \[DESIGN\] The most a connection holds of the budget, its floor and
/// the most copies its thread keeps (RULES.md D3912).
pub const SESSION_BYTES: usize = FLOOR_BYTES + MOST_COPIES * COPY_BYTES;
/// What a connection's floor is listed as in the budget's reservations.
pub const CONNECTION_CHARGE: &str = "connection";
/// What the copies of a database's connections are listed as.
pub const COPIES_CHARGE: &str = "connections' copies";
/// \[DESIGN\] The pool of `pool` bytes held under `limit` beside
/// `connections` connections and the `yielded` bytes, down to a work
/// area's share of the budget at least (RULES.md D3701, D3910). It is the
/// share of `pool` that the budget keeps once the most the connections
/// hold, `SESSION_BYTES` each, and what is yielded are taken off the top,
/// so the pool gives way to the sessions and to the system's cache
/// together (RULES.md D3912). A pool is held to half the budget, so it
/// then leaves the floors and a work area beside it. Under no limit it is
/// as given.
pub(crate) fn pool_beside(limit: Option<usize>, budget: usize, pool: usize, (connections, yielded): (usize, usize)) -> usize {
    if limit.is_none() {
        return pool;
    }
    let work = super::work_share(budget);
    let left = budget.saturating_sub(connections.saturating_mul(SESSION_BYTES)).saturating_sub(yielded);
    let scaled = u128::try_from(pool).unwrap_or(u128::MAX).saturating_mul(u128::try_from(left).unwrap_or(0));
    let share = scaled.checked_div(u128::try_from(budget).unwrap_or(u128::MAX)).map_or(pool, |s| usize::try_from(s).unwrap_or(pool));
    pool.min(share).max(work)
}

/// \[DESIGN\] The copies each of `connections` connections may keep when
/// `free` bytes of the budget are left beside the copies, `room` of them
/// kept for the work grants, at most `MOST_COPIES`.
pub(crate) fn copies_of(free: usize, room: usize, connections: usize) -> usize {
    let each = connections.saturating_mul(COPY_BYTES);
    free.saturating_sub(room).checked_div(each).map_or(MOST_COPIES, |n| n.min(MOST_COPIES))
}

/// The copies each database's connections may keep, by its admission's
/// number. A thread may serve any database, so every thread keeps the
/// least of them.
static WANTED: Mutex<BTreeMap<u64, usize>> = Mutex::new(BTreeMap::new());
/// The number of the next admission.
static NEXT: AtomicU64 = AtomicU64::new(0);

/// Notes that admission `id` wants each thread to keep `copies`, or
/// nothing once it is gone, and has every thread keep the least wanted.
fn want(id: u64, copies: Option<usize>) {
    let mut wanted = lock_builtin(&WANTED);
    match copies {
        Some(copies) => wanted.insert(id, copies),
        None => wanted.remove(&id),
    };
    // A unit test's budget leaves the copies of the tests beside it alone.
    #[cfg(not(test))]
    keep_copies(wanted.values().copied().min().unwrap_or(MOST_COPIES));
}

/// The connections in and their copies' reservation.
type Held = (usize, Option<Reservation>);

/// \[DESIGN\] What admits a database's connections, how many are in and
/// the reservation of their copies (RULES.md D3910).
pub(crate) struct Admission {
    id: u64,
    /// The connections in and their copies' reservation, changed together.
    held: Mutex<Held>,
    /// Whether the pool gave way to the connections, so it grows back as
    /// they leave.
    pool_given: AtomicBool,
}

impl Default for Admission {
    fn default() -> Admission {
        Admission { id: NEXT.fetch_add(1, Ordering::Relaxed), held: Mutex::new((0, None)), pool_given: AtomicBool::new(false) }
    }
}

impl Drop for Admission {
    fn drop(&mut self) {
        want(self.id, None);
    }
}

impl Admission {
    /// \[DESIGN\] Reserves a connection's floor of `budget`, the copies
    /// giving way first, and counts it in. `pool_gives` is asked to hold
    /// the pool to the connections then counted in `budget` if the
    /// floor still does not fit. It also says whether the copies each
    /// keeps fell.
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if the floor does not fit after both, the copies then
    /// sized again for the connections in.
    pub(crate) fn admit(&self, budget: &Arc<MemoryBudget>, pool_gives: &dyn Fn()) -> Result<(Reservation, bool)> {
        let mut held = lock_builtin(&self.held);
        let before = budget.copies();
        let floor = match budget.reserve(FLOOR_BYTES, CONNECTION_CHARGE) {
            Ok(floor) => floor,
            Err(_) => match self.pressed(&mut held, budget, pool_gives) {
                Ok(floor) => floor,
                Err(e) => {
                    self.size(&mut held, budget);
                    return Err(e);
                }
            },
        };
        let mut floor = floor;
        // Held while the connection lasts, as a pool is while the database
        // is open, so the work grants share what it leaves (D683).
        floor.stand();
        held.0 = held.0.saturating_add(1);
        budget.connections.store(held.0, Ordering::Release);
        self.size(&mut held, budget);
        Ok((floor, budget.copies() < before))
    }

    /// The floor of a login that did not fit at first, reserved once the
    /// copies have given their room back, else once the pool has.
    fn pressed(&self, held: &mut Held, budget: &Arc<MemoryBudget>, pool_gives: &dyn Fn()) -> Result<Reservation> {
        if let Some(copies) = held.1.as_mut() {
            copies.resize_anyway(0);
        }
        if let Ok(floor) = budget.reserve(FLOOR_BYTES, CONNECTION_CHARGE) {
            return Ok(floor);
        }
        budget.connections.store(held.0.saturating_add(1), Ordering::Release);
        self.pool_given.store(true, Ordering::Release);
        pool_gives();
        let floor = budget.reserve(FLOOR_BYTES, CONNECTION_CHARGE);
        if floor.is_err() {
            budget.connections.store(held.0, Ordering::Release);
        }
        floor
    }

    /// Counts a connection of `budget` out, its floor given back. A pool
    /// that gave way to the connections is asked by `pool_grows` to grow
    /// back, before the copies are sized again for those left.
    pub(crate) fn leave(&self, budget: &Arc<MemoryBudget>, pool_grows: &dyn Fn()) {
        let mut held = lock_builtin(&self.held);
        held.0 = held.0.saturating_sub(1);
        budget.connections.store(held.0, Ordering::Release);
        if self.pool_given.load(Ordering::Acquire) {
            if let Some(copies) = held.1.as_mut() {
                copies.resize_anyway(0);
            }
            pool_grows();
            if held.0 == 0 {
                self.pool_given.store(false, Ordering::Release);
            }
        }
        self.size(&mut held, budget);
    }

    /// Sizes the copies' reservation of `budget` again, as what the pool
    /// yields moved (RULES.md D3912).
    pub(crate) fn resize(&self, budget: &Arc<MemoryBudget>) {
        let mut held = lock_builtin(&self.held);
        self.size(&mut held, budget);
    }

    /// Sizes the copies' reservation of `budget` for the connections in,
    /// as the module says.
    fn size(&self, held: &mut Held, budget: &Arc<MemoryBudget>) {
        let now = held.1.as_ref().map_or(0, Reservation::bytes);
        let limit = budget.limit();
        let free = limit.saturating_sub(budget.reserved().saturating_sub(now));
        // The work grants share half of what the standing reservations,
        // the pools and the floors, leave (D683), and the copies take what
        // is free of the other half.
        let grants = limit.saturating_sub(budget.standing()) >> 1_u32;
        let mut copies = copies_of(free, grants, held.0);
        let bytes = held.0.saturating_mul(copies).saturating_mul(COPY_BYTES);
        let sized = match held.1.as_mut() {
            Some(reservation) => reservation.resize(bytes),
            None => budget.reserve(bytes, COPIES_CHARGE).map(|r| held.1 = Some(r)),
        };
        if sized.is_err() {
            // Taken meanwhile by another reservation, so what is held stays.
            copies = now.checked_div(held.0.saturating_mul(COPY_BYTES)).map_or(MOST_COPIES, |n| n.min(MOST_COPIES));
        }
        budget.copies.store(copies, Ordering::Release);
        want(self.id, Some(copies));
    }
}
