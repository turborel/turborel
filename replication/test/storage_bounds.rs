//! What a replica keeps on its own, held within its database's
//! STORAGE.MAX_BYTES (RULES.md D3421, D3423). Retention keeps no more of
//! the log than its share of the limit, and says so as the bound bites. A
//! state transfer whose staged write the limit refuses lets what it staged
//! go and waits, rather than failing, and fetches once there is room.

use std::path::Path;
use std::sync::{Arc, Mutex};

use turborel::db::{Database, OpenOptions, Standby};
use turborel::diagnostics::{Diagnostics, Event, StorageBound};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::files::RETAINED_SHARE;
use turborel::log::Lsn;
use turborel_replication::driver::Unwatched;
use turborel_replication::{Consensus, Driver, Input, Output, PageDifferences, ReplicaId, StateTransfer};
use turborel_test_support::database::number;

use crate::driver::{Stepping, parts};
use crate::transfer::filled;

/// The events told, in order.
#[derive(Clone, Default)]
struct Told(Arc<Mutex<Vec<Event>>>);

impl Diagnostics for Told {
    fn event(&self, event: &Event) {
        self.0.lock().unwrap().push(event.clone());
    }
}

impl Told {
    /// The bounds told.
    fn bounds(&self) -> Vec<StorageBound> {
        let told = self.0.lock().unwrap();
        told.iter().filter_map(|e| if let Event::StorageBound { bound } = e { Some(bound.clone()) } else { None }).collect()
    }
}

/// A database in `fs` at `dir`, telling `told`, under STORAGE.MAX_BYTES
/// `max`.
fn capped(fs: &Arc<dyn FileSystem>, dir: &str, told: &Told, max: u64) -> Database {
    let db = Database::new();
    db.set_diagnostics(Box::new(told.clone())).unwrap();
    db.open_files(fs, Path::new(dir), &OpenOptions::default()).unwrap();
    db.set_setting("STORAGE.MAX_BYTES", &number(max)).unwrap();
    db
}

/// A consensus that keeps the positions each `Retain` names.
#[derive(Default)]
struct Retained(Arc<Mutex<Vec<Lsn>>>);

impl Consensus for Retained {
    fn name(&self) -> &'static str {
        "retained"
    }
    fn step(&mut self, input: Input, _out: &mut Vec<Output>) {
        if let Input::Retain(through) = input {
            self.0.lock().unwrap().push(through);
        }
    }
}

/// Verifies: [DESIGN] RULES.md D3421, retention held to its share of the
/// limit. Asked to keep 99 bytes of four records of 10 before the
/// checkpoint, under a limit whose `RETAINED_SHARE` is 20 bytes, a
/// checkpoint keeps two, as a retention of 20 does, and the database is
/// told once, with what was kept and asked. A second checkpoint under the
/// same bound tells nothing more. Regression test (R-TEST-7).
/// REPLICATION.RETAIN_BYTES, 256 MiB by default, was kept whatever the
/// limit, so a member's log alone could fill it.
#[test]
fn retention_keeps_its_share_of_the_limit_and_says_so() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let told = Told::default();
    let max = 20 * RETAINED_SHARE;
    let db = capped(&fs, "/db", &told, max);
    let kept = Arc::new(Mutex::new(Vec::new()));
    let mut held = parts(Box::new(Retained(Arc::clone(&kept))), Arc::new(Stepping), Arc::new(Unwatched));
    (held.records, held.retain_bytes) = (vec![vec![0_u8; 10]; 4], 99);
    let driver = Driver::new(held);
    driver.share_room(&db);
    driver.log().truncate_before(Lsn(5)).unwrap();
    assert_eq!(*kept.lock().unwrap(), vec![Lsn(2)], "the records past the share let go");
    driver.share_room(&db);
    assert_eq!(told.bounds(), vec![StorageBound::Retained { kept: 20, asked: 99, max }]);
    driver.log().truncate_before(Lsn(5)).unwrap();
    driver.share_room(&db);
    assert_eq!(told.bounds().len(), 1, "told once while the bound stands");
}

/// Verifies: [DESIGN] RULES.md D3423, a state transfer under the limit.
/// A fetch by page differences, staged through the fetcher's staging file
/// system, whose staged write would pass the room its database's limit
/// leaves, is refused with SQLSTATE 53100 and told, lets what it staged
/// go, asks nothing for a while, and then begins again from the manifest
/// rather than failing. Once the limit is lifted, it fetches the export
/// whole. Regression test (R-TEST-7). The staging was written outside the
/// count, so it grew past the limit unseen.
#[test]
fn a_transfer_refused_room_lets_its_staging_go_and_waits() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let source = filled(&fs, "/source", 3000_i32);
    let mut export = source.export().unwrap();
    let told = Told::default();
    let behind = capped(&fs, "/behind", &told, 0);
    let space = behind.space().unwrap();
    behind.set_setting("STORAGE.MAX_BYTES", &number(space.used + space.reserve + 65_536)).unwrap();
    let serving = PageDifferences::new(Arc::clone(&fs), Path::new("/serving"));
    let fetching = PageDifferences::new(behind.staging_file_system(Arc::clone(&fs)).unwrap(), Path::new("/behind"));
    let start = behind.bytes_on_disk().unwrap();
    let mut fetch = fetching.begin(ReplicaId(1)).unwrap();
    let mut idle = 0_u32;
    while told.bounds().is_empty() {
        let request = fetch.request().unwrap();
        let answer = serving.serve(&mut *export, (ReplicaId(2), 7_u64), &request).unwrap().unwrap();
        assert!(!fetch.take(&answer).unwrap(), "refused, the fetch waits");
    }
    assert!(matches!(told.bounds()[0], StorageBound::Refused { .. }), "{:?}", told.bounds());
    assert_eq!(behind.bytes_on_disk().unwrap(), start, "what it staged let go");
    let request = loop {
        if let Some(request) = fetch.request() {
            break request;
        }
        fetch.waited();
        idle += 1;
    };
    assert!(idle > 5, "it waits longer than for an answer lost: {idle} ticks");
    assert_eq!(request[9], 1_u8, "the manifest asked again");
    behind.set_setting("STORAGE.MAX_BYTES", &number(0)).unwrap();
    let mut done = false;
    let mut next = Some(request);
    while !done {
        let Some(request) = next.take().or_else(|| fetch.request()) else {
            fetch.waited();
            continue;
        };
        let answer = serving.serve(&mut *export, (ReplicaId(2), 7_u64), &request).unwrap().unwrap();
        done = fetch.take(&answer).unwrap();
    }
    let fetched = fetch.fetched().unwrap();
    assert_eq!(fetched.image(), export.image());
}
