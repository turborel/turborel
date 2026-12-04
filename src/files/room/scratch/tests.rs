//! Unit tests of what a database grows on its own held within
//! STORAGE.MAX_BYTES (RULES.md R-TEST-1). They cover the checkpoint owed
//! as the log and the side files take their share of the limit, retention
//! held to its share, the writes of spill files and staged files admitted
//! against the room, and the count of a file written through the staging
//! file system.

use std::path::Path;
use std::sync::{Arc, Mutex};

use super::super::super::{FileManager, Registry};
use super::super::{CHECKPOINT_SHARE, RETAINED_SHARE, Space, Staging};
use crate::diagnostics::{Diagnostics, Event, StorageBound};
use crate::disk::io::{FileSystem, OpenMode};
use crate::disk::memory::MemoryFileSystem;
use crate::error::{Code, SqlState};

/// The events told, in order.
#[derive(Default)]
struct Told(Mutex<Vec<Event>>);

impl Diagnostics for Told {
    fn event(&self, event: &Event) {
        self.0.lock().unwrap().push(event.clone());
    }
}

impl Told {
    /// The refusals told.
    fn refused(&self) -> usize {
        self.0.lock().unwrap().iter().filter(|e| matches!(e, Event::StorageBound { bound: StorageBound::Refused { .. } })).count()
    }
}

/// A registry counting the files under /db of a file system in memory,
/// with no pool and no segment in its reserve, telling `told`, and the
/// file system.
fn counting(told: &Arc<Told>) -> (Arc<Registry>, Arc<dyn FileSystem>) {
    let inner: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    inner.create_dir_all(Path::new("/db/tmp")).unwrap();
    inner.create_dir_all(Path::new("/db/transfer")).unwrap();
    let registry = Arc::new(Registry::default());
    registry.count_in(&inner, Path::new("/db"));
    registry.count_files();
    registry.telling(Arc::<Told>::clone(told));
    (registry, inner)
}

/// Whether `e` is the refusal of a full disk, SQLSTATE 53100.
fn full(e: &crate::error::SqlError) -> bool {
    (e.code, e.state) == (Code::Resources, Some(SqlState::DISK_FULL))
}

/// Verifies: [DESIGN] RULES.md D3420, a checkpoint owed under
/// STORAGE.MAX_BYTES. It is owed once the side files, thrice, and the log
/// since the last checkpoint reach `CHECKPOINT_SHARE` of the limit, and
/// not a byte before. MC/DC of the test of a limit: no limit owes none
/// however much was logged, and a limit owes by the share.
#[test]
fn a_checkpoint_is_owed_once_the_log_and_side_files_take_their_share() {
    let told = Arc::new(Told::default());
    let (registry, inner) = counting(&told);
    assert!(!registry.checkpoint_owed(u64::MAX), "no limit");
    let fs = FileManager::over(Arc::clone(&inner), Arc::clone(&registry));
    let shadow = fs.open(Path::new("/db/data.shadow0"), OpenMode::CreateNew).unwrap();
    shadow.write_all_at(&[1; 100], 0).unwrap();
    let max = 4_000;
    registry.set_room(max, 0, 0);
    let share = max.checked_div(CHECKPOINT_SHARE).unwrap();
    assert!(registry.checkpoint_owed(share - 300), "the side files count thrice");
    assert!(!registry.checkpoint_owed(share - 301), "a byte short");
    assert!(!Registry::default().checkpoint_owed(0), "a database of no directory");
    drop((shadow, fs));
}

/// Verifies: [DESIGN] RULES.md D3421, retention held to its share of the
/// limit. Under a limit it keeps the least of what REPLICATION.RETAIN_BYTES
/// asks and `RETAINED_SHARE` of the limit, and with none all it asks.
#[test]
fn retention_keeps_no_more_than_its_share_of_the_limit() {
    let max = 8_000;
    let space = Space { used: 10, reserve: 10, max };
    assert_eq!(space.retained(u64::MAX), max.checked_div(RETAINED_SHARE).unwrap(), "held to the share");
    assert_eq!(space.retained(5), 5, "less than the share, as asked");
    assert_eq!(Space { max: 0, ..space }.retained(u64::MAX), u64::MAX, "no limit");
}

/// Verifies: [DESIGN] RULES.md D3422, a spill file's writes admitted. A
/// write that grows a spill file is admitted while the files with the
/// reserve stay within the limit, and refused with SQLSTATE 53100 past it,
/// told once a minute. A write within what the file holds, and a write of
/// a file no scratch file, such as the data file, are not asked. MC/DC of
/// the test of the growth: none, or of no scratch file, admits unasked.
#[test]
fn a_spill_file_grows_only_as_the_room_admits() {
    let told = Arc::new(Told::default());
    let (registry, inner) = counting(&told);
    let fs = FileManager::over(Arc::clone(&inner), Arc::clone(&registry));
    let spill = fs.open(Path::new("/db/tmp/turborel-1-0-0.spill"), OpenMode::CreateNew).unwrap();
    spill.write_all_at(&[1; 1_000], 0).unwrap();
    registry.set_room(1_500, 0, 0);
    spill.write_all_at(&[2; 500], 1_000).unwrap();
    let e = spill.write_all_at(&[3; 1], 1_500).unwrap_err();
    assert!(full(&e), "{e:?}");
    assert_eq!(registry.bytes_on_disk(), 1_500, "nothing written past the limit");
    spill.write_all_at(&[4; 1_500], 0).unwrap();
    let data = fs.open(Path::new("/db/data"), OpenMode::CreateNew).unwrap();
    data.write_all_at(&[5; 10], 0).unwrap();
    assert!(spill.write_all_at(&[3; 1], 1_500).is_err(), "refused again");
    assert_eq!(told.refused(), 1, "told once a minute");
    drop((spill, data, fs));
}

/// Verifies: [DESIGN] RULES.md D3423, a state transfer's staged files.
/// Written through the staging file system, each byte is counted as it is
/// written and given back as the file is removed, and a write is admitted
/// with the install's copy of every byte staged, as the install copies the
/// export into place before the staging goes.
#[test]
fn staged_files_are_counted_as_written_and_admitted_with_their_copy() {
    let told = Arc::new(Told::default());
    let (registry, inner) = counting(&told);
    let staging = Staging::over(Arc::clone(&inner), Arc::clone(&registry));
    let staged = staging.open(Path::new("/db/transfer/0"), OpenMode::CreateNew).unwrap();
    staged.write_all_at(&[1; 300], 0).unwrap();
    assert_eq!(registry.bytes_on_disk(), 300, "counted as written");
    registry.set_room(1_000, 0, 0);
    staged.write_all_at(&[2; 200], 300).unwrap();
    let e = staged.write_all_at(&[3; 1], 500).unwrap_err();
    assert!(full(&e), "501 staged and their copy would pass: {e:?}");
    assert_eq!(told.refused(), 1);
    drop(staged);
    staging.remove(Path::new("/db/transfer/0")).unwrap();
    assert_eq!(registry.bytes_on_disk(), 0, "given back as removed");
}
