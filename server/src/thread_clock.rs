//! \[DESIGN\] The clock of threads' CPU time a server's databases read
//! (RULES.md D3709), the system's clock of each thread, read through
//! `turborel-os`. A thread names its clock once, as it begins to be
//! clocked, and the database reads its time by one call of the system,
//! where the core alone opens the thread's file of scheduling counts and
//! holds it while the thread is clocked. So a connection's thread holds no
//! descriptor for its clock (`descriptors.rs`), and a read costs a call,
//! not an open file's read of text. The time is the scheduler's count of
//! the thread's time, as the file's is, so CPU_MICROS means the same.

use std::sync::Arc;

use turborel::db::Database;
use turborel::threads::ThreadClock;

/// The system's clock of each thread.
#[derive(Debug)]
struct System;

impl ThreadClock for System {
    fn this_thread(&self) -> Option<u64> {
        turborel_os::this_thread().ok()
    }

    fn nanos(&self, id: u64) -> Option<u64> {
        turborel_os::thread_nanos(id).ok()
    }
}

/// Has `db` read the threads it clocks from now of the system's clock of
/// each, where the system has one this thread can name. Elsewhere it reads
/// them as the core does alone.
pub(crate) fn register(db: &Database) {
    if turborel_os::this_thread().is_ok() {
        db.register_thread_clock(Arc::new(System));
    }
}

// Unit tests of the clock (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D3709, D3570. A database a server
    /// declares its settings on clocks a thread it serves of the system's
    /// clock where the system crate reads one, its CPU time told and
    /// growing as the thread spins, and as the core alone does elsewhere.
    #[test]
    fn a_served_databases_threads_are_clocked_by_the_system() {
        let db = Database::new();
        crate::settings::declare(&db).unwrap();
        let clocked = db.cpu_clocked();
        assert_eq!(clocked.is_some(), turborel_os::THREAD_CLOCKS || cfg!(target_os = "linux"));
        let mut n = 0_u64;
        for _ in 0..50_000_000_u64 {
            n = std::hint::black_box(n.wrapping_add(1));
        }
        let spun = db.cpu_micros();
        drop(clocked);
        if turborel_os::THREAD_CLOCKS {
            assert!(spun.is_some_and(|micros| micros > 0), "{spun:?}");
            assert!(db.cpu_micros() >= spun, "never falls");
        }
    }
}
