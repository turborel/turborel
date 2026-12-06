//! What a replica keeps on its own, held within its database's
//! STORAGE.MAX_BYTES (RULES.md D3421, D3423, D3926). Retention keeps no
//! more of the log than the room the limit leaves free, and says so as the
//! bound bites. A
//! state transfer whose staged write the limit refuses lets what it staged
//! go and waits, rather than failing, and fetches once there is room.

use std::path::Path;
use std::sync::{Arc, Mutex};

use turborel::db::{Database, OpenOptions, Standby, StateSource};
use turborel::diagnostics::{Diagnostics, Event, StorageBound};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::log::Lsn;
use turborel_replication::driver::Unwatched;
use turborel_replication::{Consensus, Driver, Fetching, Input, Output, PageDifferences, ReplicaId, StateTransfer, WholeFiles};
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

/// Verifies: [DESIGN] RULES.md D3421, D3926, retention held to the room
/// the limit leaves free. Asked to keep 99 bytes of four records of 10
/// before the checkpoint, under a limit that leaves 20 bytes free beside
/// the database's files and reserve, a checkpoint keeps two, as a
/// retention of 20 does, and the database is told once, with what was
/// kept and asked. A second checkpoint under the
/// same bound tells nothing more. Regression test (R-TEST-7).
/// REPLICATION.RETAIN_BYTES, 256 MiB by default, was kept whatever the
/// limit, so a member's log alone could fill it.
#[test]
fn retention_keeps_the_room_left_free_and_says_so() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let told = Told::default();
    let db = capped(&fs, "/db", &told, 0);
    let space = db.space().unwrap();
    let max = space.used + space.reserve + 20;
    db.set_setting("STORAGE.MAX_BYTES", &number(max)).unwrap();
    let kept = Arc::new(Mutex::new(Vec::new()));
    let mut held = parts(Box::new(Retained(Arc::clone(&kept))), Arc::new(Stepping), Arc::new(Unwatched));
    (held.records, held.retain_bytes) = (vec![turborel_replication::Record::from(vec![0_u8; 10]); 4], 99);
    let driver = Driver::new(held);
    driver.share_room(&db);
    driver.log().truncate_before(Lsn(5)).unwrap();
    assert_eq!(*kept.lock().unwrap(), vec![Lsn(2)], "the records past the room let go");
    driver.share_room(&db);
    assert_eq!(told.bounds(), vec![StorageBound::Retained { kept: 20, asked: 99, max }]);
    driver.log().truncate_before(Lsn(5)).unwrap();
    driver.share_room(&db);
    assert_eq!(told.bounds().len(), 1, "told once while the bound stands");
}

/// Verifies: [DESIGN] RULES.md D3423, a state transfer under the limit.
/// A fetch by either built-in transfer, staged through the fetcher's
/// staging file system, whose staged write would pass the room its
/// database's limit leaves, is refused with SQLSTATE 53100 and told, lets
/// what it staged go, asks nothing for a while, and then begins again from
/// the manifest rather than failing. Once the limit is lifted, it fetches
/// the export whole. Regression test (R-TEST-7). The staging was written
/// outside the count, so it grew past the limit unseen.
#[test]
fn a_transfer_refused_room_lets_its_staging_go_and_waits() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let source = filled(&fs, "/source", 3000_i32);
    let serving = PageDifferences::new(Arc::clone(&fs), Path::new("/serving"));
    let whole = WholeFiles::new(Arc::clone(&fs), "/serving".into());
    for (n, by_pages) in [(0_u8, true), (1_u8, false)] {
        let told = Told::default();
        let dir = format!("/behind{n}");
        let behind = capped(&fs, &dir, &told, 0);
        let space = behind.space().unwrap();
        behind.set_setting("STORAGE.MAX_BYTES", &number(space.used + space.reserve + 65_536)).unwrap();
        let staging = behind.staging_file_system(Arc::clone(&fs)).unwrap();
        let fetching: Box<dyn StateTransfer> = if by_pages {
            Box::new(PageDifferences::new(staging, Path::new(&dir)))
        } else {
            Box::new(WholeFiles::new(staging, Path::new(&dir).join("transfer")))
        };
        let serving_too: &dyn StateTransfer = if by_pages { &serving } else { &whole };
        let mut export = source.export().unwrap();
        let start = behind.bytes_on_disk().unwrap();
        let mut fetch = fetching.begin(ReplicaId(1)).unwrap();
        let first = refused(&mut *fetch, serving_too, &mut *export, &told);
        assert_eq!(behind.bytes_on_disk().unwrap(), start, "what it staged let go, by pages {by_pages}");
        behind.set_setting("STORAGE.MAX_BYTES", &number(0_u64)).unwrap();
        let (mut done, mut next) = (false, Some(first));
        while !done {
            let Some(request) = next.take().or_else(|| fetch.request()) else {
                fetch.waited();
                continue;
            };
            let answer = serving_too.serve(&mut *export, (ReplicaId(2), 7_u64), &request).unwrap().unwrap();
            done = fetch.take(&answer).unwrap();
        }
        assert_eq!(fetch.fetched().unwrap().image(), export.image());
    }
}

/// Drives `fetch` against `serving` out of `export` until a staged write
/// is refused and `told` hears of it, then waits for its next request,
/// which it checks waited longer than an answer lost and asks for the
/// manifest again, and returns.
fn refused(fetch: &mut dyn Fetching, serving: &dyn StateTransfer, export: &mut dyn StateSource, told: &Told) -> Vec<u8> {
    while told.bounds().is_empty() {
        let request = fetch.request().unwrap();
        let answer = serving.serve(export, (ReplicaId(2), 7_u64), &request).unwrap().unwrap();
        assert!(!fetch.take(&answer).unwrap(), "refused, the fetch waits");
    }
    assert!(matches!(told.bounds()[0], StorageBound::Refused { .. }), "{:?}", told.bounds());
    let mut idle = 0_u32;
    let request = loop {
        if let Some(asked) = fetch.request() {
            break asked;
        }
        fetch.waited();
        idle += 1;
    };
    assert!(idle > 5, "it waits longer than for an answer lost: {idle} ticks");
    assert_eq!(request[9], 1_u8, "the manifest asked again");
    request
}

/// Verifies: [DESIGN] RULES.md D3423, D3660, D3661, a refused transfer
/// told and given room. A fetch by either built-in transfer whose staged
/// write its database's limit refuses gives, once, the bytes of the
/// export it was refused for, all its files' lengths, and asks nothing
/// while it waits. Told it has room while it waits for an answer, it
/// waits on. Its limit lifted and told so, it asks for the manifest
/// again at once, with no tick waited, and fetches the export whole.
/// Regression test (R-TEST-7). A fetch refused room asked again only once
/// its wait ran out, whatever its limit did, and said nothing of what it
/// needed.
#[test]
fn a_transfer_refused_room_says_what_it_needs_and_asks_again_once_given_room() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let source = filled(&fs, "/source", 3000_i32);
    let serving = PageDifferences::new(Arc::clone(&fs), Path::new("/serving"));
    let whole = WholeFiles::new(Arc::clone(&fs), "/serving".into());
    for (n, by_pages) in [(0_u8, true), (1_u8, false)] {
        let told = Told::default();
        let dir = format!("/given{n}");
        let behind = capped(&fs, &dir, &told, 0);
        let space = behind.space().unwrap();
        behind.set_setting("STORAGE.MAX_BYTES", &number(space.used + space.reserve + 65_536)).unwrap();
        let staging = behind.staging_file_system(Arc::clone(&fs)).unwrap();
        let fetching: Box<dyn StateTransfer> = if by_pages {
            Box::new(PageDifferences::new(staging, Path::new(&dir)))
        } else {
            Box::new(WholeFiles::new(staging, Path::new(&dir).join("transfer")))
        };
        let serving_too: &dyn StateTransfer = if by_pages { &serving } else { &whole };
        let mut export = source.export().unwrap();
        let bytes: u64 = export.files().iter().map(|f| f.length).sum();
        let mut fetch = fetching.begin(ReplicaId(1)).unwrap();
        assert_eq!(fetch.refused(), None, "nothing refused yet");
        let mut first = fetch.request();
        fetch.room_given();
        assert_eq!(fetch.request(), None, "waiting for an answer, not for room, it waits on");
        while told.bounds().is_empty() {
            let request = first.take().or_else(|| fetch.request()).unwrap();
            let answer = serving_too.serve(&mut *export, (ReplicaId(2), 7_u64), &request).unwrap().unwrap();
            assert!(!fetch.take(&answer).unwrap(), "refused, the fetch waits");
        }
        assert_eq!(fetch.refused(), Some(bytes), "the export's bytes, by pages {by_pages}");
        assert_eq!(fetch.refused(), None, "given once");
        assert_eq!(fetch.request(), None, "it waits for room");
        behind.set_setting("STORAGE.MAX_BYTES", &number(0_u64)).unwrap();
        fetch.room_given();
        let mut next = fetch.request();
        assert_eq!(next.as_ref().map(|r| r[9]), Some(1_u8), "the manifest asked again at once, by pages {by_pages}");
        let mut done = false;
        while !done {
            let Some(request) = next.take().or_else(|| fetch.request()) else {
                fetch.waited();
                continue;
            };
            let answer = serving_too.serve(&mut *export, (ReplicaId(2), 7_u64), &request).unwrap().unwrap();
            done = fetch.take(&answer).unwrap();
        }
        assert_eq!(fetch.fetched().unwrap().image(), export.image());
    }
}
