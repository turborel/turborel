//! \[DESIGN\] The memory limit the node's budgets follow (RULES.md D2960).
//! MEMORY.LIMIT_BYTES gives it in place of any a program's source gives,
//! as the container's limit, and is the node's, as each node's memory is
//! its own.

use super::builtin::{DATABASE, at_least, defined, whole};
use super::{Definition, Key};

/// MEMORY.LIMIT_BYTES, after the targets of backups.
pub const MEMORY_LIMIT_BYTES: Key = Key(109);

/// The settings of the memory limit, in the order of their keys.
pub(super) fn definitions() -> [Definition; 1] {
    [Definition {
        node: true,
        ..defined(
            ("MEMORY.LIMIT_BYTES", at_least(0), whole(0)),
            DATABASE,
            "The bytes the process may hold; zero follows the limit the program reads, as a server reads the least of its container's and its machine's memory, or none. As it changes the defaults of MEMORY.BUDGET_BYTES become three quarters of it, STORAGE.POOL_BYTES a third of that, STORAGE.CACHE_BYTES an eighth, MEMORY.WORK_BYTES a sixteenth up to 256 MiB and STORAGE.SYSTEM_CACHE_BYTES the rest, and a value set is held to that budget, and to half of it for the pool and the cache. A change holds at once.",
        )
    }]
}
