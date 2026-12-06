//! \[DESIGN\] The end of a service of the database, which its files watch
//! (`files/served.rs`, RULES.md D3824). Each service has transactions of
//! its own, so their end is its end. It ends as its changes stop, and as a
//! database opened again in place ends it (`db/standby/reopen.rs`). Its
//! files then make none of the database's own, so no record appended
//! before the stop, outside the checkpoints' turn, begins a segment of the
//! log after it.

use std::sync::Arc;

use super::Transactions;
use crate::files::ServiceEnd;

impl Transactions {
    /// The end of this service, as the module says.
    pub(crate) fn files_end(&self) -> Arc<ServiceEnd> {
        Arc::clone(&self.files_end)
    }

    /// Halts the clock as the database's changes stop (`stop_changes`),
    /// and ends this service, as the module says.
    pub(super) fn halt(&self) {
        self.clock.halt();
        self.files_end.end();
    }
}

// Unit tests of a service's end (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
