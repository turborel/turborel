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
            "The bytes the process may hold, which MEMORY.BUDGET_BYTES, STORAGE.POOL_BYTES, STORAGE.CACHE_BYTES, MEMORY.WORK_BYTES and STORAGE.SYSTEM_CACHE_BYTES follow as it changes; zero follows the limit the program reads, as a server reads the least of its container's and its machine's memory, or none. Their defaults become three quarters of it for the budget, a third of that for the pool, an eighth for the cache, a sixteenth up to 256 MiB for the work area and the quarter left for the system's cache, and a value set is held to that budget, and to half of it for the pool and the cache. A change holds at once.",
        )
    }]
}
