//! \[EXTENSION\] INFORMATION_SCHEMA.SERVER, one row of counts, for the
//! database's owner and a user granted the role MONITOR the owner created
//! (RULES.md D42, D334, D1487, D1488, D2482).
//!
//! It counts workers running a statement, statements waiting for one,
//! connections, and those refused past SERVER.MAX_CONNECTIONS or their
//! user's CONNECTION LIMIT (D1486), told or closed at once. It counts the database's transactions committed and
//! rolled back since it was opened, of every session, served or not. It
//! counts what the database did of its work (`Database::counted`): the rows
//! its sessions read and wrote and when their last call ended, its buffer
//! pool's hits and misses, the pages of its data file read and written, the
//! bytes its log appended, those its archive has still to take, and the
//! bytes it holds on disk. It counts the bytes the server's connections
//! received and sent, of those served and those closed (`traffic.rs`).
//! Each is read as the row is, with no lock any statement takes as it runs.
//! COUNTING_SINCE is when the database's counts began, as it was made, and
//! goes on as they do when it is opened again in place.
//! SERVER_COUNTING_SINCE is when the server's own began, as it started
//! (RULES.md D2551). A reader sees a reset by either moving.
//! BACKUP_TARGETS shows the node's BACKUP.TARGETS as it holds now, so a
//! reader sees where backups may go and that a SIGHUP took the file's list
//! (RULES.md D3055). It names where backups go, so it is NULL to a reader
//! that does not take them, as SETTINGS shows the setting (RULES.md D3522).
//!
//! CLIENT_CA_DIGEST, CLIENT_CA_AUTHORITIES and CLIENT_CA_TAKEN show the
//! SHA-256 of the file of SERVER.TLS_CLIENT_CA the listeners' TLS took
//! last, the authorities it holds and when it was taken, each NULL while
//! no client is asked for a certificate, or of a database whose settings
//! name no listener's TLS (RULES.md D3525).
//!
//! It shows the memory limit the database follows, null for none, and
//! where it is read from, with the budget and the buffer pool held to it,
//! and the bytes reserved of the budget (RULES.md D2963).
//!
//! Of a database kept on a store it shows whether it holds its claim of
//! the space, HOLDING or FENCED (RULES.md D3541), its cache's bytes, hits
//! and misses, and the objects it read, put, listed and removed of the
//! store with the bytes put (RULES.md D3542). Each is null off a store.
//!
//! \[EXTENSION\] CPU_MICROS is the CPU time the database's own threads
//! spent since it was made (RULES.md D3570). They are its executor's
//! workers, its jobs' threads and the connections' homes that serve it,
//! each clocked as it begins and ends, and each live one read as the row
//! is (`threads/clocks.rs`). No statement reads a clock for it. A request
//! that found no home, run on any free thread, is not counted. It is null
//! where the system tells no thread's CPU time.
//!
//! \[DESIGN\] OPEN_FILES_LIMIT is the soft limit of descriptors the
//! server's process holds, read as the row is, as the server took it by
//! SERVER.OPEN_FILES_LIMIT (RULES.md D3708). It is null for no limit, and
//! where the system bounds no files by such a limit, as Windows.
//!
//! \[DESIGN\] MAX_CONNECTIONS is SERVER.MAX_CONNECTIONS. CONNECTIONS_CHARGED
//! is the bytes the connections logged in to the database hold of its
//! budget, their floors and their threads' copies of pages (RULES.md D3910).
//! COPIES_PER_THREAD is the copies each thread may keep now, fewer as the
//! connections' memory runs short. REFUSED_OVER_MEMORY counts the logins
//! refused as the budget could not hold another floor even then, counted in
//! REFUSED too.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use turborel::catalog::ColumnDesc;
use turborel::db::{Counting, EndedCounts};
use turborel::disk::store::StoreCounts;
use turborel::error::Result;
use turborel::settings::BACKUP_TARGETS;
use turborel::storage::Row;
use turborel::system::{Seen, SystemTable};
use turborel::value::Value;
use turborel::value::datetime::utc_of_unix;

use super::activity::{time, time_column};
use super::{Shown, count, counted, counted_or_null, text};
use crate::settings::MAX_CONNECTIONS;

/// The columns of the server's own counts, then the database's
/// transactions, in order.
const OWN: [&str; 7] = ["WORKERS_BUSY", "STATEMENTS_WAITING", "CONNECTIONS", "REFUSED", "CLOSED_UNTOLD", "COMMITTED", "ROLLED_BACK"];
/// The columns of what the database and the connections counted of their
/// work, never null, in order.
const WORK: [&str; 9] =
    ["ROWS_READ", "ROWS_WRITTEN", "BYTES_RECEIVED", "BYTES_SENT", "POOL_HITS", "POOL_MISSES", "PAGES_READ", "PAGES_WRITTEN", "LOG_BYTES"];
/// The characters of BACKUP_TARGETS, as many as BACKUP.TARGETS holds.
const TARGETS_LENGTH: u32 = 65_536;
/// The columns of the budget and pool held to the memory limit, after the
/// limit and its source, never null, in order (RULES.md D2963).
const MEMORY: [&str; 3] = ["MEMORY_BUDGET", "MEMORY_RESERVED", "POOL_BYTES"];
/// \[DESIGN\] The longest word a limit's source is shown by, of
/// `LimitSource::kind`.
const SOURCE_LENGTH: u32 = 32;
/// How many counts of a store SERVER shows.
const STORE_COUNTS: usize = 8;
/// The columns of what a store counted, null off a store, in order
/// (RULES.md D3542).
const STORE: [&str; STORE_COUNTS] = [
    "STORE_CACHE_BYTES",
    "STORE_CACHE_HITS",
    "STORE_CACHE_MISSES",
    "STORE_GETS",
    "STORE_PUTS",
    "STORE_BYTES_PUT",
    "STORE_LISTS",
    "STORE_DELETES",
];
/// \[DESIGN\] The longest word STORE_STATE is shown by, of
/// `StoreState::word`.
const STATE_LENGTH: u32 = 8;
/// The characters of a SHA-256 digest in hexadecimal.
const DIGEST_LENGTH: u32 = 64;

/// \[EXTENSION\] INFORMATION_SCHEMA.SERVER.
pub(crate) struct Server(pub(crate) Arc<Shown>, pub(crate) EndedCounts, pub(crate) Counting);

impl Shown {
    /// The connections served, and the bytes they and those closed
    /// received and sent.
    fn served(&self) -> (u64, (u64, u64)) {
        let rows = self.locked();
        let connections = u64::try_from(rows.len()).unwrap_or(u64::MAX);
        let add = |(r, s): (u64, u64), (more_r, more_s): (u64, u64)| (r.saturating_add(more_r), s.saturating_add(more_s));
        let live = rows.values().fold((0, 0), |sum, e| add(sum, e.traffic.now()));
        drop(rows);
        (connections, add(live, self.closed_traffic.now()))
    }
}

impl SystemTable for Server {
    fn name(&self) -> &'static str {
        "SERVER"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        let mut columns: Vec<ColumnDesc> = OWN.into_iter().chain(WORK).map(counted).collect();
        columns.extend([counted_or_null("ARCHIVE_PENDING_BYTES"), counted_or_null("BYTES_ON_DISK"), time_column("LAST_STATEMENT_ENDED")]);
        // [EXTENSION] When the counts began, the database's and the server's own (RULES.md D2551).
        columns.extend([time_column("COUNTING_SINCE"), time_column("SERVER_COUNTING_SINCE")]);
        // [DESIGN] The node's targets of backups (RULES.md D3055, D3522).
        columns.push(text("BACKUP_TARGETS", TARGETS_LENGTH, false));
        columns.extend([counted_or_null("MEMORY_LIMIT"), text("MEMORY_LIMIT_SOURCE", SOURCE_LENGTH, true)]);
        columns.extend(MEMORY.map(counted));
        // [EXTENSION] The claim and the counts of a store (RULES.md D3541, D3542).
        columns.push(text("STORE_STATE", STATE_LENGTH, false));
        columns.extend(STORE.map(counted_or_null));
        // [EXTENSION] The client authorities taken (RULES.md D3525).
        columns.extend([
            text("CLIENT_CA_DIGEST", DIGEST_LENGTH, false),
            counted_or_null("CLIENT_CA_AUTHORITIES"),
            time_column("CLIENT_CA_TAKEN"),
        ]);
        // [EXTENSION] The CPU its own threads spent (RULES.md D3570).
        columns.push(counted_or_null("CPU_MICROS"));
        // [DESIGN] The process's limit of open files (RULES.md D3708).
        columns.push(counted_or_null("OPEN_FILES_LIMIT"));
        // [DESIGN] The connections' memory (RULES.md D3910).
        columns.extend(["MAX_CONNECTIONS", "CONNECTIONS_CHARGED", "COPIES_PER_THREAD", "REFUSED_OVER_MEMORY"].map(counted));
        columns
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        if !seen.may_monitor() {
            return Ok(Vec::new());
        }
        let shown = &self.0;
        let (connections, (received, sent)) = shown.served();
        let read = |n: &AtomicU64| count(n.load(Ordering::Relaxed));
        let ended = self.1.now();
        let work = self.2.now().unwrap_or_default();
        let sessions = work.sessions;
        let or_null = |n: Option<u64>| n.map_or(Value::Null, count);
        let memory = seen.memory();
        let bytes = |n: usize| count(u64::try_from(n).unwrap_or(u64::MAX));
        let mut row = vec![
            read(&shown.busy),
            read(&shown.waiting),
            count(connections),
            read(&shown.refused),
            read(&shown.closed),
            count(ended.committed),
            count(ended.rolled_back),
            count(sessions.rows_read),
            count(sessions.rows_written),
            count(received),
            count(sent),
            count(work.pool_hits),
            count(work.pool_misses),
            count(work.pages_read),
            count(work.pages_written),
            count(work.log_bytes),
            or_null(work.archive_pending_bytes),
            or_null(work.bytes_on_disk),
            sessions.last_ended.map_or(Value::Null, time),
            work.since.map_or(Value::Null, |at| time(utc_of_unix(at))),
            time(utc_of_unix(shown.started.get())),
            targets(seen),
            memory.followed.limit.map_or(Value::Null, bytes),
            Value::Char(memory.followed.source.into()),
            bytes(memory.budget),
            bytes(memory.reserved),
            bytes(memory.pool),
            work.store_state.map_or(Value::Null, |state| Value::Char(state.word().into())),
        ];
        row.extend(store_counts(work.store));
        row.extend(authorities(shown));
        row.push(or_null(self.2.cpu_micros()));
        row.push(or_null(turborel_os::open_files().ok().and_then(|limits| limits.soft.finite())));
        let most = seen.state.settings().known(MAX_CONNECTIONS).map_or(0, |key| seen.state.settings().count(key));
        row.extend([bytes(most), bytes(memory.connections), bytes(memory.copies), read(&shown.over_memory)]);
        Ok(vec![row])
    }
}

/// \[DESIGN\] The node's BACKUP.TARGETS as it holds now (RULES.md D3055),
/// or NULL to a reader that neither owns the database nor holds BACKUP, as
/// SETTINGS shows the setting (RULES.md D3522).
fn targets(seen: &Seen<'_>) -> Value {
    if seen.may_back_up() { Value::Char(seen.state.settings().word(BACKUP_TARGETS).into()) } else { Value::Null }
}

/// \[EXTENSION\] The digest, the count and the time of the client
/// authorities the listeners' TLS took last, null for none (RULES.md D3525).
fn authorities(shown: &Shown) -> [Value; 3] {
    let Some(a) = shown.tls.get().and_then(Weak::upgrade).and_then(|tls| tls.authorities()) else {
        return std::array::from_fn(|_| Value::Null);
    };
    [Value::Char(a.digest.as_str().into()), count(a.count), time(utc_of_unix(a.taken))]
}

/// The values of STORE's columns of `counts`, null off a store.
fn store_counts(counts: Option<StoreCounts>) -> [Value; STORE_COUNTS] {
    let Some(c) = counts else { return std::array::from_fn(|_| Value::Null) };
    [c.cache_bytes, c.cache_hits, c.cache_misses, c.gets, c.puts, c.bytes_put, c.lists, c.deletes].map(count)
}
