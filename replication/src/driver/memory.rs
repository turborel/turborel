//! \[DESIGN\] What a driver holds in memory, counted against its
//! database's memory budget (RULES.md D3306, D3308). Its log's window is
//! held once, shared with its consensus (D3301), and counted as it changes
//! in one reservation, `LOG_HELD`, with what the consensus holds beyond it,
//! such as the logs of other members a view change weighs. The reservation
//! grows past the budget's limit rather than refuse, as the log cannot let
//! go a record the group needs, and so the pools and work areas are
//! refused first. It stands up to the window's share of the budget, which
//! the planner leaves it.
//!
//! The window is held to that share by the database's checkpoints, which
//! come due once the records since the last take their share
//! (`turborel::log::HELD_LOG_SHARE`), and by retention, which keeps before
//! the checkpoint no more than its share, however much REPLICATION.RETAIN_BYTES
//! asks.

use std::mem::size_of;
use std::sync::Arc;

use turborel::error::Result;
use turborel::log::HELD_LOG_SHARE;
use turborel::memory::{MemoryBudget, Reservation};

use super::{Core, Driver};
use crate::Record;

/// \[DESIGN\] What the reservation of a replica's log is called, as
/// INFORMATION_SCHEMA.MEMORY_RESERVATIONS shows it (RULES.md D3308).
pub const LOG_HELD: &str = "replication log";

/// \[DESIGN\] The bytes a record held costs beyond its own. They are its
/// count's header, a strong and a weak count of a word each, and its place
/// in the window, a pointer and a length (`Record`).
const RECORD_OVERHEAD: usize = size_of::<Record>().saturating_add(size_of::<usize>().saturating_mul(2));

/// The budget a driver counts in, and its reservation.
pub(super) struct Counted {
    budget: Arc<MemoryBudget>,
    held: Reservation,
}

impl Driver {
    /// \[DESIGN\] Counts what it holds in memory against `budget` from now
    /// on, its database's, as the module's documentation tells.
    ///
    /// # Errors
    ///
    /// The driver's failure.
    pub fn count_in(&self, budget: &Arc<MemoryBudget>) -> Result<()> {
        let mut held = budget.reserve(0, LOG_HELD)?;
        held.stand_up_to(window_share(budget));
        let mut core = self.core()?;
        core.counted = Some(Counted { budget: Arc::clone(budget), held });
        core.count_held();
        Ok(())
    }
}

impl Core {
    /// Brings the reservation to what is held now.
    pub(super) fn count_held(&mut self) {
        let bytes = self.held_bytes();
        if let Some(counted) = self.counted.as_mut() {
            counted.held.resize_anyway(bytes);
        }
    }

    /// The bytes held, the window's records and their overhead, and what
    /// the consensus holds beyond them.
    fn held_bytes(&self) -> usize {
        let records = usize::try_from(self.marks.between(0, self.marks.len())).unwrap_or(usize::MAX);
        let overhead = self.records.len().saturating_mul(RECORD_OVERHEAD);
        records.saturating_add(overhead).saturating_add(self.consensus.held_beyond())
    }

    /// \[DESIGN\] The bytes of records before the last checkpoint that
    /// retention keeps. They are REPLICATION.RETAIN_BYTES, held to their
    /// share of the budget once it is known (RULES.md D3306).
    pub(super) fn retained_bytes(&self) -> u64 {
        self.counted.as_ref().map_or(self.retain_bytes, |counted| self.retain_bytes.min(share(&counted.budget)))
    }
}

/// A share of `budget`'s limit, `HELD_LOG_SHARE` of it.
fn share(budget: &MemoryBudget) -> u64 {
    u64::try_from(budget.limit().checked_div(HELD_LOG_SHARE).unwrap_or(0)).unwrap_or(u64::MAX)
}

/// The most the window holds by its shares, that since the checkpoint and
/// that retained before it, two of `share`.
fn window_share(budget: &MemoryBudget) -> usize {
    budget.limit().checked_div(HELD_LOG_SHARE).unwrap_or(0).saturating_mul(2)
}

