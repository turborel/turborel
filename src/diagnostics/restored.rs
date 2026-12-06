//! \[EXTENSION\] What a database tells of a cluster's range restored from
//! a backup as it was seeded (RULES.md D3609), or restored in place as of a
//! point (RULES.md D3752), as an event (`Event::Restored`).

/// \[EXTENSION\] A range a page node seeded, restored from a backup and
/// recovered through the archive, as `turboreld --restore` reports it, or
/// restored in place as of a point, with what the restore did
/// (`Event::Restored`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restored {
    /// The range's number.
    pub range: u64,
    /// The backup restored.
    pub backup: String,
    /// Why it was chosen.
    pub chosen: String,
    /// The records replayed.
    pub records: u64,
    /// The last record replayed.
    pub last: u64,
    /// The timeline the range begins.
    pub timeline: u32,
    /// \[EXTENSION\] Of a restore in place, the last record of the range's
    /// log it holds, its branch, and the backup empty; none of a seed
    /// (RULES.md D3752).
    pub branch: Option<u64>,
}
