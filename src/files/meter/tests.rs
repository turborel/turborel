//! Unit tests of the count of a database's bytes on disk and the room
//! STORAGE.MAX_BYTES leaves (RULES.md R-TEST-1). They cover writes past a
//! file's end, its size set, its removal, a rename over another, a file
//! out of the directory, a walk that finds files another file system wrote
//! and keeps open files counted, and the admission of a change by the limit
//! and its reserve.

use std::path::Path;
use std::sync::Arc;

use super::super::{FileManager, Registry};
use crate::disk::io::{FileSystem, OpenMode};
use crate::disk::memory::MemoryFileSystem;
use crate::error::{Code, SqlState};

/// A manager of a file system in memory that counts the files under /db,
/// with the system under it, counted by a first walk.
fn counted() -> (FileManager, Arc<Registry>, Arc<dyn FileSystem>) {
    let inner: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    inner.create_dir_all(Path::new("/db/log")).unwrap();
    let registry = Arc::new(Registry::default());
    registry.count_in(&inner, Path::new("/db"));
    registry.count_files();
    (FileManager::over(Arc::clone(&inner), Arc::clone(&registry)), registry, inner)
}

/// Verifies: [DESIGN] RULES.md D1480. The count moves as files change. A
/// write past a file's end adds what it reached past, one within it adds
/// nothing, a size set moves it either way, a removal takes the file's
/// bytes, a rename over another file takes the bytes of the one replaced,
/// and a directory removed whole takes all of its files. A file out of the
/// directory is never counted.
#[test]
fn the_count_follows_writes_sizes_removals_and_renames() {
    let (fs, registry, _) = counted();
    let a = fs.open(Path::new("/db/data"), OpenMode::CreateNew).unwrap();
    a.write_all_at(&[1; 100], 0).unwrap();
    a.write_all_at(&[2; 10], 50).unwrap();
    assert_eq!(registry.bytes_on_disk(), 100, "a write within the file adds nothing");
    a.write_all_at(&[3; 10], 195).unwrap();
    assert_eq!(registry.bytes_on_disk(), 205);
    a.set_size(40).unwrap();
    assert_eq!(registry.bytes_on_disk(), 40, "cut");
    let b = fs.open(Path::new("/db/log/1"), OpenMode::CreateNew).unwrap();
    b.write_all_at(&[4; 60], 0).unwrap();
    let out = fs.open(Path::new("/elsewhere"), OpenMode::CreateNew).unwrap();
    out.write_all_at(&[5; 1000], 0).unwrap();
    assert_eq!(registry.bytes_on_disk(), 100, "a file out of the directory is not counted");
    fs.rename(Path::new("/db/log/1"), Path::new("/db/data")).unwrap();
    assert_eq!(registry.bytes_on_disk(), 60, "the file replaced is gone");
    b.write_all_at(&[6; 10], 60).unwrap();
    assert_eq!(registry.bytes_on_disk(), 70, "the renamed file is still counted");
    fs.remove(Path::new("/db/data")).unwrap();
    assert_eq!(registry.bytes_on_disk(), 0);
    b.write_all_at(&[7; 10], 100).unwrap();
    assert_eq!(registry.bytes_on_disk(), 0, "a file removed moves the count no more");
    let c = fs.open(Path::new("/db/log/2"), OpenMode::CreateNew).unwrap();
    c.write_all_at(&[8; 30], 0).unwrap();
    fs.remove_tree(Path::new("/db/log")).unwrap();
    assert_eq!(registry.bytes_on_disk(), 0, "a directory removed whole");
    drop((a, b, c, out));
}

/// Verifies: [DESIGN] RULES.md D1480. A walk counts the files as they are,
/// those another file system wrote among them, and a file a handle holds
/// open goes on moving the count after it. A file the walk did not find,
/// as one gone behind the manager's back, is no longer counted.
#[test]
fn a_walk_finds_the_files_as_they_are_and_keeps_open_ones_counted() {
    let (fs, registry, inner) = counted();
    let a = fs.open(Path::new("/db/data"), OpenMode::CreateNew).unwrap();
    a.write_all_at(&[1; 100], 0).unwrap();
    let staged = inner.open(Path::new("/db/log/staged"), OpenMode::CreateNew).unwrap();
    staged.write_all_at(&[2; 25], 0).unwrap();
    assert_eq!(registry.bytes_on_disk(), 100, "written by another file system");
    registry.count_files();
    assert_eq!(registry.bytes_on_disk(), 125, "found by the walk");
    a.write_all_at(&[3; 10], 100).unwrap();
    assert_eq!(registry.bytes_on_disk(), 135, "the open file still counted");
    inner.remove(Path::new("/db/log/staged")).unwrap();
    registry.count_files();
    assert_eq!(registry.bytes_on_disk(), 110);
    drop((a, staged));
}

/// Verifies: [DESIGN] RULES.md D1482. A change is admitted while the bytes
/// counted, what it writes and the reserve stay within STORAGE.MAX_BYTES,
/// and refused past it with SQLCODE -918 and SQLSTATE 53100. The reserve is
/// twice the side files and the pool, and the catalog and a segment of the
/// log. A limit of 0 is none, and a database of no directory is refused
/// nothing. MC/DC of the test of no limit, each condition alone true. A
/// limit of 0 counted admits, and so does a limit of 1 not counted, while
/// a limit counted refuses.
#[test]
fn a_change_is_admitted_within_the_limit_and_its_reserve() {
    let (fs, registry, _) = counted();
    let side = fs.open(Path::new("/db/data.shadow"), OpenMode::CreateNew).unwrap();
    side.write_all_at(&[1; 10], 0).unwrap();
    let catalog = fs.open(Path::new("/db/catalog.1"), OpenMode::CreateNew).unwrap();
    catalog.write_all_at(&[2; 7], 0).unwrap();
    registry.set_room(0, 100, 50);
    assert_eq!(registry.reserve(), 2 * (10 + 100) + 7 + 50);
    registry.admit_bytes(u64::MAX).unwrap();
    let max = 17 + registry.reserve();
    registry.set_room(max, 100, 50);
    registry.admit_bytes(0).unwrap();
    let e = registry.admit_bytes(1).unwrap_err();
    assert_eq!((e.code, e.state), (Code::Resources, Some(SqlState::DISK_FULL)));
    assert!(e.msg.starts_with("the change would leave"), "{}", e.msg);
    let alone = Registry::default();
    alone.set_room(1, 0, 0);
    alone.admit_bytes(u64::MAX).unwrap();
    drop((side, catalog));
}
