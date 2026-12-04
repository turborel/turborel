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
            "The bytes the process may hold, which MEMORY.BUDGET_BYTES, STORAGE.POOL_BYTES and STORAGE.CACHE_BYTES follow as it changes; zero follows the limit the program reads, as a server reads its container's, or none. Their defaults become three quarters of it for the budget and an eighth of that for the pool and the cache, and a value set is held to that budget, and to half of it for the pool and the cache. A change holds at once.",
        )
    }]
}
