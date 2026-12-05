//! \[DESIGN\] The file descriptors a server's process may hold, and what is
//! sized of them (RULES.md D3703). The system bounds the descriptors a
//! process holds by its soft limit, and past it a file is not opened and a
//! connection not taken. So the server sizes both of what is left of it.
//!
//! A connection holds three. Its socket is one, and the copy its watch
//! looks at for a client gone is another (`transport/watch.rs`). The
//! thread that runs its statements reads its CPU time through a file
//! opened once (`turborel::threads`), the third. The workers running
//! statements apart and the logins being checked hold one each, of their
//! threads. A few dozen more are the process's own, its standard streams,
//! its listeners, its runtime's reactor, its log and the meters of the
//! database's own threads (`RESERVE`). What is left is the database's
//! files, shared equally by the databases served, each at least
//! `LEAST_FILES`. FILES.MAX_OPEN's default is that share
//! (`databases/descriptors.rs`).
//!
//! A connection past what the descriptors have room for beside the files
//! and threads is refused at once (SQLSTATE 08004), as one past
//! SERVER.MAX_CONNECTIONS is, so the server never runs out of descriptors
//! as a connection arrives (`server.rs`).
//!
//! The soft limit is read of `/proc/self/limits` on Linux. Elsewhere it is
//! not, and nothing is sized of it, as raising or reading it needs a call
//! of the system the standard library does not make.

/// The descriptors a connection holds, its socket, its watch's copy and
/// its thread's clock, as the module says.
pub const PER_CONNECTION: usize = 3;
/// \[DESIGN\] The descriptors held apart from the connections, the
/// statements' and logins' threads and the database's files. An idle
/// server holds its standard streams, its listeners, its reactor, its log
/// and a clock for each of its two dozen background threads, a few dozen
/// in all. Twice that leaves room for a listener added and a file a
/// backup opens beside them.
pub const RESERVE: usize = 64;
/// \[DESIGN\] The least FILES.MAX_OPEN sized of the descriptors. A database
/// holds its data file, catalog, log and undo open at once, six files
/// measured at any table count, and a statement's spill files beside
/// them, so sixteen keep its work from waiting on each other's files.
pub const LEAST_FILES: usize = 16;

/// Linux's account of the process's limits.
const LIMITS: &str = "/proc/self/limits";
/// The line of `LIMITS` that gives the soft and hard limit of descriptors.
const OPEN_FILES: &str = "Max open files";

/// \[DESIGN\] The soft limit of the descriptors the process may hold, if
/// the system tells it and it is a number, as the module says.
pub fn soft_limit() -> Option<usize> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    std::fs::read_to_string(LIMITS).ok().and_then(|text| soft_of(&text))
}

/// The soft limit of descriptors `/proc/self/limits`'s text gives, none
/// if it says none or no number.
fn soft_of(limits: &str) -> Option<usize> {
    let line = limits.lines().find_map(|l| l.strip_prefix(OPEN_FILES))?;
    line.split_whitespace().next()?.parse().ok()
}

/// What a server's descriptors are shared by: the connections it takes,
/// the threads of each database beside them, its workers and its logins,
/// and the databases it serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sharers {
    /// SERVER.MAX_CONNECTIONS.
    pub connections: usize,
    /// SERVER.WORKERS and SERVER.MAX_LOGINS of a database.
    pub threads: usize,
    /// The databases served, the default among them.
    pub databases: usize,
}

impl Sharers {
    /// The descriptors the databases' threads hold, beside the
    /// connections'.
    fn threads(&self) -> usize {
        self.threads.saturating_mul(self.databases.max(1))
    }
}

/// \[DESIGN\] FILES.MAX_OPEN's default for each database of `sharers`,
/// what `soft` leaves after `RESERVE`, the connections and the threads,
/// shared equally, at least `LEAST_FILES`.
pub fn files_each(soft: usize, sharers: Sharers) -> usize {
    let held = sharers.connections.saturating_mul(PER_CONNECTION).saturating_add(sharers.threads()).saturating_add(RESERVE);
    soft.saturating_sub(held).checked_div(sharers.databases.max(1)).unwrap_or(0).max(LEAST_FILES)
}

/// \[DESIGN\] The connections `soft` has room for beside `files`, the
/// files the databases may hold open in all, and the threads of
/// `sharers`, as the module says.
pub fn connections_within(soft: usize, files: usize, sharers: Sharers) -> usize {
    soft.saturating_sub(files.saturating_add(sharers.threads()).saturating_add(RESERVE)).checked_div(PER_CONNECTION).unwrap_or(0)
}

// Unit tests of what is sized of the descriptors (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// The sharers of the defaults on one processor: 100 connections, 8
    /// workers and 4 logins, one database.
    const ONE: Sharers = Sharers { connections: 100, threads: 12, databases: 1 };

    /// Verifies: [DESIGN] RULES.md D3703. The soft limit is the first
    /// number of `/proc/self/limits`'s line of open files, and none where
    /// it says unlimited or the line is missing.
    #[test]
    fn the_soft_limit_is_read_of_the_limits() {
        let text = "Limit                     Soft Limit           Hard Limit           Units\n\
                    Max processes             63438                63438                processes\n\
                    Max open files            1024                 1048576              files\n";
        assert_eq!(soft_of(text), Some(1024));
        assert_eq!(soft_of("Max open files            unlimited            unlimited            files\n"), None);
        assert_eq!(soft_of("Max processes 10 10 processes\n"), None);
        if cfg!(target_os = "linux") {
            assert!(soft_limit().is_some_and(|n| n > 0), "Linux tells it");
        } else {
            assert_eq!(soft_limit(), None);
        }
    }

    /// Verifies: [DESIGN] RULES.md D3703. Over a table of soft limits, a
    /// shell's 1024, a hosted runner's 65536 and a service's 1048576, the
    /// files of a database are what is left after the reserve, three for
    /// each connection and one for each thread, shared by the databases,
    /// and never fewer than `LEAST_FILES`. The connections that have room
    /// beside those files then hold SERVER.MAX_CONNECTIONS, so the two
    /// sizes fit the limit together.
    #[test]
    fn the_files_are_what_the_connections_and_threads_leave() {
        let shapes = [(1024, 648), (65_536, 65_160), (1_048_576, 1_048_200)];
        for (soft, files) in shapes {
            assert_eq!(files_each(soft, ONE), files, "{soft}");
            assert_eq!(connections_within(soft, files, ONE), ONE.connections, "{soft}");
        }
        let two = Sharers { databases: 2, ..ONE };
        assert_eq!(files_each(1024, two), 318, "shared by two databases");
        assert_eq!(connections_within(1024, 2 * 318, two), 100);
        let crowded = Sharers { connections: 400, ..ONE };
        assert_eq!(files_each(1024, crowded), LEAST_FILES, "at least the least");
        assert_eq!(connections_within(1024, LEAST_FILES, crowded), 310, "fewer than SERVER.MAX_CONNECTIONS");
        assert_eq!(connections_within(1024, 2000, ONE), 0, "none past the limit");
    }
}
