//! \[DESIGN\] CHECKPOINT.AFTER_MS, the milliseconds after which a
//! checkpoint comes due once something was logged since the last
//! (RULES.md D3960). The bounds by changes and by bytes are the older
//! settings' (`builtin.rs`). When it comes due is `db/checkpoint.rs`'s.

use super::builtin::{DATABASE, at_least, defined, whole};
use super::{Definition, Key};

/// CHECKPOINT.AFTER_MS, after STORAGE.JOURNAL_BYTES.
pub const CHECKPOINT_AFTER_MS: Key = Key(117);

/// \[DESIGN\] The default of CHECKPOINT.AFTER_MS, two minutes (RULES.md
/// D3960). Recovery repeats the history logged since the last checkpoint,
/// each record applied without the reads and waits that made it, so the
/// period bounds the replay after a crash to about its length. A checkpoint
/// writes at most CHECKPOINT.AFTER_BYTES, since that bound comes due first
/// past it, about a second of a device writing a GB a second. Two minutes
/// is the shortest period at which that second stays under a hundredth of
/// the device's time.
pub const AFTER_MS: i128 = 120_000;

/// The setting of the checkpoints' period, in the order of its key.
pub(super) fn after_ms() -> Definition {
    defined(
        ("CHECKPOINT.AFTER_MS", at_least(0), whole(AFTER_MS)),
        DATABASE,
        "The milliseconds since the last checkpoint ended, or since the first transaction after the database opened, after which a checkpoint is asked for if anything was logged since, by the end of a transaction or by the checkpoint job looking again on its own as the time comes, which the job then takes on its own thread. A database that logs nothing takes none. Zero takes none by time.",
    )
}
