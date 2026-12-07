//! \[DESIGN\] A definition logged outside a transaction, from its record's
//! append until its change is published (RULES.md D4147). A change of the
//! definitions, as CREATE USER makes, appends its record and syncs it
//! before it publishes the state that holds it (`Database::change`). A
//! checkpoint takes the log's end with the gate shut and captures the
//! state published (`db/checkpoint.rs`). One taken between the append and
//! the publication recorded an image whose position is past the record
//! but whose catalog lacks it. Recovery replays the log from that position
//! on, so a database killed before its next checkpoint opened again
//! without the definition, and its replica, holding the log past it, was
//! never given it again. A sync on a replicated log waits for the group,
//! so the window spans a round trip and, as views change, much longer.
//!
//! So the record is appended with the gate held and the definition noted
//! in flight. A checkpoint that shuts the gate while one is in flight opens
//! it again and waits for the turn that logged it to end, which publishes
//! the change (`Database::wait_defined`). The turn's end clears the note.
//! A definition of a transaction is published with its commit, under the
//! gate, and recovery reads its transaction's records from the first, so
//! it is never noted.

use std::sync::atomic::Ordering;

use super::Transactions;
use crate::error::Result;

impl Transactions {
    /// `append`, the record of a definition, run with the gate held. One
    /// logged `alone`, outside a transaction, is noted in flight until the
    /// turn that logged it ends.
    pub(crate) fn defining<T>(&self, alone: bool, append: impl FnOnce() -> Result<T>) -> Result<T> {
        let _gate = self.gate.enter();
        if alone {
            self.defining.store(true, Ordering::SeqCst);
        }
        append()
    }

    /// Whether a definition is logged and not yet published.
    pub(crate) fn is_defining(&self) -> bool {
        self.defining.load(Ordering::SeqCst)
    }

    /// No definition in flight, as a turn ends.
    pub(crate) fn defined(&self) {
        self.defining.store(false, Ordering::SeqCst);
    }
}
