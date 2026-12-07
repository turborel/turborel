//! The row changes and log bytes counted since the last checkpoint, by
//! which a checkpoint is found due (RULES.md D1137, D1231).

use std::sync::atomic::Ordering;

use super::Transactions;
use crate::log::{Log, Lsn};

impl Transactions {
    /// Row changes logged since the last checkpoint taken.
    pub(crate) fn since_checkpoint(&self) -> u64 {
        self.logged.load(Ordering::Relaxed).saturating_sub(self.checkpointed.load(Ordering::Relaxed))
    }

    /// The bytes `log` holds from the last checkpoint to `to`, told by its
    /// positions (RULES.md D1137, D1231). Before the first checkpoint the
    /// first call notes `to` as the start and counts none.
    pub(crate) fn bytes_since_checkpoint(&self, log: &dyn Log, to: Lsn) -> u64 {
        let from = match self.checkpointed_at.load(Ordering::Relaxed) {
            0 => self.checkpointed_at.compare_exchange(0, to.0, Ordering::Relaxed, Ordering::Relaxed).err().unwrap_or(to.0),
            from => from,
        };
        log.bytes_between(Lsn(from), to)
    }

    /// The row changes logged so far, as a checkpoint captures what it holds
    /// through the log's position `through`. It notes `through` too. Only
    /// one checkpoint captures at a time.
    pub(crate) fn captured(&self, through: Lsn) -> u64 {
        self.capturing_at.store(through.0, Ordering::Relaxed);
        self.logged.load(Ordering::Relaxed)
    }

    /// Notes a checkpoint taken. It holds the first `logged` row changes and
    /// the position `captured` noted.
    pub(crate) fn checkpointed(&self, logged: u64) {
        self.checkpointed.fetch_max(logged, Ordering::Relaxed);
        self.checkpointed_at.fetch_max(self.capturing_at.load(Ordering::Relaxed), Ordering::Relaxed);
    }
}
