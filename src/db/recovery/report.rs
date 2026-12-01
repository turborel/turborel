//! What recovery did, and how long each phase of an open after a crash
//! took (RULES.md D25, D1497).

use std::time::Duration;

/// What recovery did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RecoveryReport {
    /// Records read.
    pub records: u64,
    /// Definitions replayed, such as `<schema>`s and indexes.
    pub definitions: u64,
    /// Transactions that changed rows or definitions and committed.
    pub committed: u64,
    /// Transactions that changed rows or definitions and did not commit.
    /// They rolled back, or were interrupted after changing rows.
    pub not_committed: u64,
    /// Row changes redone.
    pub redone: u64,
    /// Row changes undone.
    pub undone: u64,
    /// Bytes cut from the end of the log as it opened. They are what writes
    /// a crash interrupted left, of records never synced, so they hold no
    /// committed transaction (`OpenedLog::cut`).
    pub cut: u64,
    /// \[DESIGN\] How long each phase of the open took (RULES.md D1497).
    pub phases: OpenPhases,
}

/// \[DESIGN\] How long each phase of an open after a crash took, so an
/// open that takes long names the phase that did (RULES.md D1497). Each is
/// zero of a phase the open did not run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpenPhases {
    /// Reading the catalog and the image it last recorded, and opening the
    /// log.
    pub catalog: Duration,
    /// Replaying the log, its undo and redo.
    pub replay: Duration,
    /// Mending the indexes reopened where recovery touched rows.
    pub mend: Duration,
    /// Building anew the indexes that could not be reopened.
    pub rebuild: Duration,
    /// Recording its image again, as not clean, before it serves.
    pub image: Duration,
}
