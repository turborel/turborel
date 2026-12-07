//! \[EXTENSION\] The archive at a clean stop (RULES.md D4150, D4151). A
//! database stopping cleanly with ARCHIVE.MODE ON archives every durable
//! record not yet archived before it reports closed. It takes a forced
//! round, the round `archive_now` takes, so the records short of
//! ARCHIVE.SEGMENT_BYTES go as a segment of their own, named by its first
//! and last positions as every segment is. The next round, once the
//! database runs again, lists the archive and begins after that segment's
//! last record, so no record is archived twice and none is left out.
//!
//! A target out of reach is tried again each tenth of a second, until the
//! stop's bound passes. That is ARCHIVE.TIMEOUT_MS, the most a record
//! waits to be archived, and no more than SERVER.SHUTDOWN_TIMEOUT_MS
//! where a server declares it with a limit. The stop then goes on, and
//! the event `ArchiveBehind` names the last record archived, so an
//! operator knows how far the archive goes. Records not archived are
//! kept in the log, which a checkpoint truncates no further than the
//! archive (RULES.md D163), and the archiver takes them once the database
//! runs again.

use std::time::{Duration, Instant};

use super::LEAST_WAIT;
use crate::backup::decide::{archive_stop_bound, archive_stop_retried};
use crate::db::Database;
use crate::diagnostics::Event;
use crate::error::{Code, SqlError};
use crate::value::Value;

/// \[EXTENSION\] The server's setting whose limit on a stop bounds the
/// archive's wait too (RULES.md D4151). The server declares it, so a
/// database no server serves has none.
const SHUTDOWN_TIMEOUT: &str = "SERVER.SHUTDOWN_TIMEOUT_MS";

impl Database {
    /// \[EXTENSION\] Archives every durable record not yet archived, as a
    /// clean stop does before the database closes, and tells what it did
    /// as an event, `ArchivedAtStop` with the last record archived or
    /// `ArchiveBehind` with why the rest were not, as the module says
    /// (RULES.md D4150, D4151). It does nothing while ARCHIVE.MODE is OFF,
    /// or while its changes are held, as a follower's are. A replica's
    /// node calls it as it stops, before its database is deposed, and
    /// `close` calls it after its checkpoint.
    pub fn archive_at_stop(&self) {
        let asked = match self.archive_asked(true) {
            Ok(Some(asked)) => asked,
            Ok(None) => return,
            Err(e) => return self.archive_left_behind(e),
        };
        let bound = archive_stop_bound(asked.timeout, self.shutdown_limit());
        let began = Instant::now();
        loop {
            match self.archive_told(&asked) {
                Ok(through) => return self.emit(&Event::ArchivedAtStop { through: through.map(|at| at.0) }),
                Err(e) if archive_stop_retried(e.code == Code::Io, began.elapsed(), bound) => {
                    std::thread::sleep(LEAST_WAIT.min(bound.saturating_sub(began.elapsed())));
                }
                Err(e) => return self.archive_left_behind(e),
            }
        }
    }

    /// Tells that the stop leaves the archive behind for `error`, at the
    /// last record archived if it is known.
    fn archive_left_behind(&self, error: SqlError) {
        let through = self.backups().archiver_stands().ok().and_then(|(_, at)| at).map(|at| at.0);
        self.emit(&Event::ArchiveBehind { through, error });
    }

    /// The limit SERVER.SHUTDOWN_TIMEOUT_MS sets on a stop, if a server
    /// declares it.
    fn shutdown_limit(&self) -> Option<Duration> {
        let Ok(Value::Exact(d)) = self.setting(SHUTDOWN_TIMEOUT) else { return None };
        u64::try_from(d.units).ok().map(Duration::from_millis)
    }
}
