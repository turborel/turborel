//! Unit tests of the room STORAGE.MAX_BYTES leaves (RULES.md R-TEST-1).
//! They cover the free pages of the data file taken off once the bytes
//! alone would pass the limit, the room a member reports, and the room
//! of the group's other members a change must fit too.

use std::path::Path;
use std::sync::Arc;

use super::super::{FileManager, Registry};
use super::{Space, UNBOUNDED};
use crate::disk::buffer::{BufferPool, Clock};
use crate::disk::encoding::Pipeline;
use crate::disk::io::{DiskFile, FileSystem, OpenMode};
use crate::disk::memory::MemoryFileSystem;
use crate::disk::pager::Pager;
use crate::error::{Code, SqlState};
use crate::hash::crc::{CRC32_ISCSI, Crc};

/// The bytes of a page of the pager the tests hold.
const PAGE: u64 = 4096;

/// A registry counting the files under /db, with a file of `bytes` there,
/// and the pool of a pager outside it with `pages` pages, `freed` of them
/// free. The pager is the registry's data file. The manager and the file
/// are kept open.
fn with_free_pages(bytes: usize, pages: u64, freed: u64) -> (Arc<Registry>, FileManager, Box<dyn DiskFile>) {
    let inner: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    inner.create_dir_all(Path::new("/db")).unwrap();
    let registry = Arc::new(Registry::default());
    registry.count_in(&inner, Path::new("/db"));
    registry.count_files();
    let fs = FileManager::over(Arc::clone(&inner), Arc::clone(&registry));
    let file = fs.open(Path::new("/db/data"), OpenMode::CreateNew).unwrap();
    file.write_all_at(&vec![1; bytes], 0).unwrap();
    let hash = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
    let page_size = u32::try_from(PAGE).unwrap();
    let pager = Pager::create(&MemoryFileSystem::new(), Path::new("/pages"), hash, Pipeline::none(), page_size).unwrap();
    let pool = Arc::new(BufferPool::new(64, Box::new(Clock::new(64))).unwrap());
    let id = pool.add_pager(Arc::new(pager));
    let made: Vec<_> = (0..pages).map(|_| pool.new_page(id).unwrap().0).collect();
    for &page in made.iter().take(usize::try_from(freed).unwrap()) {
        pool.free(id, page).unwrap();
    }
    registry.hold_data(Some((Arc::clone(&pool), id)));
    (registry, fs, file)
}

/// Verifies: [DESIGN] RULES.md D1482, the free pages of the data file.
/// Once the bytes counted and the reserve pass the limit, the free pages
/// are taken off, as the pager fills them before it grows the file. MC/DC
/// of the test of the room with the free pages, the test of the bytes
/// alone false in both: with the free pages within the limit the change
/// is admitted, and one byte more it is refused. The bytes alone within
/// the limit admit at once.
#[test]
fn the_free_pages_are_taken_off_once_the_bytes_alone_pass() {
    let (registry, fs, file) = with_free_pages(10_000, 6, 2);
    let (pages, page_size) = (6, PAGE);
    let free = registry.room.free_bytes();
    assert!(free >= 2 * page_size && free <= pages * page_size, "{free}");
    registry.set_room(1, 100, 50);
    let reserve = registry.reserve();
    let used = registry.bytes_on_disk();
    let max = used + reserve - free + 7;
    registry.set_room(max, 100, 50);
    registry.admit_bytes(7).unwrap();
    let e = registry.admit_bytes(8).unwrap_err();
    assert_eq!((e.code, e.state), (Code::Resources, Some(SqlState::DISK_FULL)));
    registry.set_room(used + reserve + 8, 100, 50);
    registry.admit_bytes(8).unwrap();
    assert_eq!(registry.space(), Some(Space { used: used - free, reserve, max: used + reserve + 8 }), "reported less the free pages");
    drop((file, fs));
}

/// Verifies: [DESIGN] RULES.md D1483, the room of the group's other
/// members. A room with no limit allows any change, and one past its limit
/// none. A change must fit the least room the group leaves, though its own
/// database has no limit, and it is refused with the same SQLSTATE 53100.
/// MC/DC of the test of the group's room: bounded and too large refuses,
/// unbounded and of any size admits, bounded and small enough admits.
#[test]
fn a_change_fits_the_room_the_group_leaves() {
    assert_eq!(Space { used: 1, reserve: 1, max: 0 }.allows(), UNBOUNDED, "no limit");
    assert_eq!(Space { used: 60, reserve: 40, max: 100 }.allows(), 1, "at the limit, a change of nothing");
    assert_eq!(Space { used: 61, reserve: 40, max: 100 }.allows(), 0, "past it");
    let registry = Registry::default();
    registry.admit_bytes(u64::MAX).unwrap();
    registry.hold_group(5);
    registry.admit_bytes(4).unwrap();
    let e = registry.admit_bytes(5).unwrap_err();
    assert_eq!((e.code, e.state), (Code::Resources, Some(SqlState::DISK_FULL)));
    assert!(e.msg.starts_with("the change would leave the files of a member"), "{}", e.msg);
    registry.hold_group(0);
    assert!(registry.admit_bytes(0).is_err(), "a member past its limit");
    registry.hold_group(UNBOUNDED);
    registry.admit_bytes(u64::MAX).unwrap();
    assert_eq!(registry.space(), None, "a database of no directory reports none");
}
