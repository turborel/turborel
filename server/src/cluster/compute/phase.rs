//! Where a compute node's writer stands, and whether it writes its range
//! now (RULES.md D3610, D4100).

use std::sync::PoisonError;

use super::{Phase, Writer};

impl Writer {
    /// It stands at `phase` now.
    pub(super) fn entered(&self, phase: Phase) {
        *self.phase.lock().unwrap_or_else(PoisonError::into_inner) = phase;
    }

    /// Where it stands.
    pub(super) fn phase(&self) -> Phase {
        self.phase.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// \[EXTENSION\] Whether it writes its range now, as a connection
    /// naming the range is served by the node that does (RULES.md D3610,
    /// D4100). It does from its claim on, while it claims again or waits to,
    /// as its claim is the one in force. It does not while its range is
    /// restored, as its claim then names no address, nor once another
    /// writer fenced it.
    pub(in crate::cluster) fn writes(&self) -> bool {
        match self.phase() {
            Phase::Claiming | Phase::Serving | Phase::Waiting => true,
            Phase::Fenced(..) | Phase::Restoring => false,
        }
    }
}
