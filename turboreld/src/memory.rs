//! \[DESIGN\] The memory limit `turboreld`'s databases follow, and how it
//! gives memory back (RULES.md D2964, D3700). The limit is the machine's,
//! the least of its container's and its physical memory
//! (`turborel::memory::Machine`), so the defaults fit a virtual machine of
//! 512 MB and a host of 128 GB alike. Where neither can be read it is
//! refused and told, the budgets then keeping their settings.
//! MEMORY.LIMIT_BYTES set stands over it. Memory is given back by
//! jemalloc's purge where the program allocates through jemalloc, so the
//! pages the pools and statements freed leave the process at once, rather
//! than as jemalloc's decay would. Built on the system's allocator, the
//! program gives back what that allocator gives back of itself.

use std::sync::Arc;

use turborel::error::Result;
use turborel::memory::{LimitSource, Machine};

/// The machine's limit, memory given back through the program's
/// allocator.
struct Followed(Machine);

impl LimitSource for Followed {
    fn limit(&self) -> Result<Option<usize>> {
        self.0.limit()
    }

    fn kind(&self) -> &'static str {
        self.0.kind()
    }

    fn bound(&self) -> Result<(Option<usize>, &'static str)> {
        self.0.bound()
    }

    fn give_back(&self) {
        give_back();
    }
}

/// The source of the limit the server's databases follow.
pub(crate) fn machine() -> Arc<dyn LimitSource> {
    Arc::new(Followed(Machine::new()))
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

    /// Verifies: [DESIGN] RULES.md D2964, D3700. The program's source is
    /// the machine's, read as `Machine` reads it, and giving memory back
    /// purges, which may be asked at any time.
    #[test]
    fn the_program_follows_the_machine() {
        let source = machine();
        let read = Machine::new();
        assert_eq!(source.kind(), read.kind());
        assert_eq!(source.bound().map_err(|e| e.code), read.bound().map_err(|e| e.code));
        assert_eq!(source.limit().map_err(|e| e.code), read.limit().map_err(|e| e.code));
        source.give_back();
        source.give_back();
    }
}
