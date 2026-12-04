//! \[DESIGN\] The memory limit `turboreld`'s databases follow, and how it
//! gives memory back (RULES.md D2964). The limit is the container's,
//! version 2's `memory.max` on Linux (`turborel::memory::contained`),
//! which elsewhere is refused and told, the budgets then keeping their
//! settings. MEMORY.LIMIT_BYTES set stands over it. Memory is given back by
//! jemalloc's purge where the program allocates through jemalloc, so the
//! pages the pools and statements freed leave the process at once, rather
//! than as jemalloc's decay would. Built on the system's allocator, the
//! program gives back what that allocator gives back of itself.

use std::sync::Arc;

use turborel::error::Result;
use turborel::memory::{LimitSource, SOURCE_CONTAINER, contained};

/// The container's limit, memory given back through the program's
/// allocator.
struct Container;

impl LimitSource for Container {
    fn limit(&self) -> Result<Option<usize>> {
        contained()
    }

    fn kind(&self) -> &'static str {
        SOURCE_CONTAINER
    }

    fn give_back(&self) {
        give_back();
    }
}

/// The source of the limit the server's databases follow.
pub(crate) fn container() -> Arc<dyn LimitSource> {
    Arc::new(Container)
}

/// Purges jemalloc's arenas, where the program allocates through it.
#[cfg(all(feature = "jemalloc", not(target_env = "msvc")))]
fn give_back() {
    // Whether it purged changes nothing, as the next fall asks again.
    let _purged = turborel_jemalloc::purge();
}

/// Nothing, as the system's allocator gives back of itself.
#[cfg(not(all(feature = "jemalloc", not(target_env = "msvc"))))]
fn give_back() {}

// Unit tests of the source (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D2964. The program's source is the
    /// container's, read as `contained` reads it, and giving memory back
    /// purges, which may be asked at any time.
    #[test]
    fn the_program_follows_the_container() {
        let source = container();
        assert_eq!(source.kind(), SOURCE_CONTAINER);
        assert_eq!(source.limit().map_err(|e| e.code), contained().map_err(|e| e.code));
        source.give_back();
        source.give_back();
    }
}
