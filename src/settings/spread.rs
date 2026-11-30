//! \[EXTENSION\] How far a query's parallel parts spread over the members
//! of its replica group (RULES.md D1517, `parts.rs`).

use super::builtin::{at_least, count, defined};
use super::{Definition, Effect, Key};

/// EXECUTOR.SPREAD_MEMBERS, at its key's place after the debugger's pause
/// timeout.
pub const EXECUTOR_SPREAD_MEMBERS: Key = Key(98);
/// EXECUTOR.SPREAD_WORKERS.
pub const EXECUTOR_SPREAD_WORKERS: Key = Key(99);

/// A setting a session may set for itself, from its next statement.
const SESSION: (bool, Effect) = (true, Effect::Statement);

/// The settings of spreading, in the order of their keys.
pub(super) fn definitions() -> [Definition; 2] {
    [
        defined(
            ("EXECUTOR.SPREAD_MEMBERS", at_least(0), count(0)),
            SESSION,
            "The most other members of its replica group a query's parallel part runs some of its morsels on, each member that has applied the log through the statement's snapshot. Zero, the default, runs every part on its own node alone. The planner spreads a part over fewer when its rows would cost more to send than to read. Its rows are the same either way.",
        ),
        defined(
            ("EXECUTOR.SPREAD_WORKERS", at_least(0), count(0)),
            SESSION,
            "The threads each member is asked to give a part spread to it, no more than its own EXECUTOR.WORKERS. Zero, the default, means as many as the part runs on here.",
        ),
    ]
}
