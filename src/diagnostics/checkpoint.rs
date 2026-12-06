//! \[DESIGN\] What a database tells of its checkpoints (RULES.md D25), a
//! checkpoint taken and the log grown with checkpoints overdue, as events
//! (`Event::CheckpointTaken`, `Event::CheckpointOverdue`).

use std::time::Duration;

use crate::error::SqlError;
use crate::threads::JobPolicy;

/// \[DESIGN\] What a checkpoint took (`Event::CheckpointTaken`, RULES.md
/// D810), in microseconds. It tells the whole, and the steps writers feel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CheckpointTook {
    /// From asked to taken.
    pub micros: u64,
    /// Writers held, from the gate asked shut to opened again. The engines'
    /// capture is inside it (steps 1 and 2).
    pub shut_micros: u64,
    /// The checkpoint record logged and synced (step 4).
    pub sync_micros: u64,
    /// The captures made durable, the image recorded, the log truncated
    /// (steps 5 to 7).
    pub finish_micros: u64,
    /// Pages written to the tables file while it was taken, written back
    /// or captured.
    pub pages: u64,
}

/// \[DESIGN\] Why checkpoints let the log grow (`Event::CheckpointOverdue`).
#[derive(Debug, Clone)]
pub enum Overdue {
    /// Each is refused with this error. It is a damaged table (RULES.md
    /// D19), a failed sync of the log (D25), or a failure of its own.
    Refused(SqlError),
    /// They are taken, but an open transaction keeps the log from its
    /// first record, logged this long ago.
    Transaction(Duration),
    /// None is taken. JOBS.POLICY, as it is, leaves them to the program
    /// (MANUAL) or to none (PAUSED). Or it is AUTOMATIC and its thread is
    /// behind.
    NotTaken(JobPolicy),
}
