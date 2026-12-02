//! \[EXTENSION\] How far a query's parallel parts spread over the members
//! of its replica group (RULES.md D1517, `parts.rs`).

use super::builtin::{at_least, count, defined};
use super::{Definition, Effect, Key};

/// EXECUTOR.SPREAD_MEMBERS, at its key's place after the store's
/// settings.
pub const EXECUTOR_SPREAD_MEMBERS: Key = Key(103);
/// EXECUTOR.SPREAD_WORKERS.
pub const EXECUTOR_SPREAD_WORKERS: Key = Key(104);
/// EXECUTOR.SPREAD_MORSEL_COST.
pub const EXECUTOR_SPREAD_MORSEL_COST: Key = Key(105);

/// A setting a session may set for itself, from its next statement.
const SESSION: (bool, Effect) = (true, Effect::Statement);

/// The settings of spreading, in the order of their keys.
pub(super) fn definitions() -> [Definition; 3] {
    [
        defined(
            ("EXECUTOR.SPREAD_MEMBERS", at_least(0), count(0)),
            SESSION,
            "The most other members of its replica group a query's parallel part runs some of its morsels on, each member that has applied the log through the statement's snapshot. Zero, the default, runs every part on its own node alone. The planner spreads a part over fewer when its rows would cost more to send than to read. A node of one thread, EXECUTOR.DEGREE of 1 among them, still spreads a part its members are worth, its own thread reading a share, so leave this at 0 to read serially. Its rows are the same either way.",
        ),
        defined(
            ("EXECUTOR.SPREAD_WORKERS", at_least(0), count(0)),
            SESSION,
            "The threads each member is asked to give a part spread to it, no more than its own EXECUTOR.WORKERS. Zero, the default, means as many as each member stated as its link opened, its own EXECUTOR.WORKERS then, or as many as the part runs on here of a member that stated none. The last member a part takes may be asked for fewer, as many as its morsels are still worth sending.",
        ),
        defined(
            ("EXECUTOR.SPREAD_MORSEL_COST", at_least(0), count(700)),
            SESSION,
            "What each morsel a member gives back costs this member in the round trips of its link, in rows read, and a part's opening on its members as many as twenty morsels. The planner spreads a part only where the rows it reads outweigh its rows given back and these. The default is that of links between hosts of one network, and zero counts none, as of links that cost nothing. Its rows are the same either way.",
        ),
    ]
}
