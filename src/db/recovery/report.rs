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

/// \[DESIGN\] The entries the last open's mending added to the indexes of
/// one method, and the time its workers took on them, a worker's each
/// added, whether they ran beside each other or not
/// (`Database::mended_on_open`, RULES.md D1497).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MethodMended {
    /// The method's name.
    pub method: String,
    /// Entries added.
    pub entries: u64,
    /// Time looking each entry up and adding those lacking.
    pub spent: Duration,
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
    /// Of `replay`, decoding the changes it read, as they are read back
    /// from the work area they spilled to, and the rows they touched.
    pub decode: Duration,
    /// Of `replay`, taking back the index entries of the images of each
    /// change redone.
    pub take_back: Duration,
    /// Mending the indexes reopened where recovery touched rows.
    pub mend: Duration,
    /// Of `mend`, reading the version now of each row touched, in row
    /// order.
    pub reads: Duration,
    /// Building anew the indexes that could not be reopened.
    pub rebuild: Duration,
    /// Recording its image again, as not clean, before it serves.
    pub image: Duration,
}
