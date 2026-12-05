//! Unit tests of a checkpoint's capture, copy on write (RULES.md D590,
//! R-TEST-1, R-TEST-2). The sealed batch holds each page as it was when
//! the capture began, whoever took it, after a crash too. The pool reads
//! each as written since.

use std::path::Path;
use std::sync::Arc;

use crate::disk::buffer::{BufferPool, Clock, FileId};
use crate::disk::encoding::Pipeline;
use crate::disk::io::{Durability, FileSystem};
use crate::disk::memory::MemoryFileSystem;
use crate::disk::pager::{PageId, Pager};
use crate::disk::shadow::ShadowFileSystem;
use crate::hash::HashFunction;
use crate::hash::crc::{CRC32_ISCSI, Crc};

const PATH: &str = "/d/data";
const PAGE: u32 = 4096;
/// Pages of filler, read to evict the others.
const FILLER: u64 = 24;

fn hash() -> Arc<dyn HashFunction> {
    Arc::new(Crc::new(CRC32_ISCSI).unwrap())
}

/// The data file on `shadows` in a pool of `frames`, made if `made` and
/// else opened.
fn pool_over(shadows: &ShadowFileSystem, frames: usize, made: bool) -> (BufferPool, FileId) {
    let path = Path::new(PATH);
    let pager = if made {
        Pager::create(shadows, path, hash(), Pipeline::none(), PAGE).unwrap()
    } else {
        Pager::open(shadows, path, &[hash()], &[]).unwrap().0
    };
    let pool = BufferPool::new(frames, Box::new(Clock::new(frames))).unwrap();
    let file = pool.add_pager(Arc::new(pager));
    (pool, file)
}

/// Page `id` of `file` holds `content` from now on.
fn put(pool: &BufferPool, file: FileId, id: u64, content: &[u8]) {
    let mut page = pool.write(file, PageId(id)).unwrap();
    page.clear();
    page.extend_from_slice(content);
}

/// What page `id` of `file` holds.
fn got(pool: &BufferPool, file: FileId, id: u64) -> Vec<u8> {
    pool.read(file, id).unwrap().to_vec()
}

/// Version `v` of page `id`. It is small, but for page 4's second, which is
/// past its page and so written with writers held.
fn version(id: u64, v: u8) -> Vec<u8> {
    let len = if id == 4 && v == 2 { 6000 } else { 100 };
    vec![u8::try_from(id).unwrap().wrapping_mul(16).wrapping_add(v); len]
}

/// A disk holding pages 0 to 4 at version 1 and `FILLER` pages after,
/// committed. A pool of `frames` over it holds pages 0 to 4 at version 2,
/// and a new page 5 too, all dirty.
fn dirty(frames: usize) -> (Arc<dyn FileSystem>, Arc<ShadowFileSystem>, BufferPool, FileId) {
    let disk: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    disk.create_dir_all(Path::new("/d")).unwrap();
    let shadows = Arc::new(ShadowFileSystem::new(Arc::clone(&disk), hash()));
    let (pool, file) = pool_over(&shadows, frames, true);
    for id in 0..5 + FILLER {
        let (page, mut held) = pool.new_page(file).unwrap();
        assert_eq!(page, PageId(id));
        held.extend_from_slice(&version(id, 1));
    }
    pool.sync(file, Durability::Full).unwrap();
    shadows.commit().unwrap();
    for id in 0..5 {
        put(&pool, file, id, &version(id, 2));
    }
    let (page, mut held) = pool.new_page(file).unwrap();
    assert_eq!(page, PageId(5 + FILLER));
    held.extend_from_slice(&version(5, 2));
    drop(held);
    (disk, shadows, pool, file)
}

/// The capture a checkpoint begins with its writers held. The writers are
/// held, pages owed, the rest written, and the batch sealed.
fn begin(shadows: &ShadowFileSystem, pool: &BufferPool, file: FileId) -> super::Capture {
    shadows.hold().unwrap();
    let capture = pool.capture(file).unwrap();
    pool.sync(file, Durability::Full).unwrap();
    shadows.seal_capturing().unwrap();
    capture
}

/// Checks that after a crash the pages are as the capture began, each at
/// version 2.
fn crashed_holds_the_capture(disk: &Arc<dyn FileSystem>) {
    let shadows = ShadowFileSystem::new(Arc::clone(disk), hash());
    let (pool, file) = pool_over(&shadows, 8, false);
    for id in 0..5 {
        assert_eq!(got(&pool, file, id), version(id, 2), "page {id}");
    }
    assert_eq!(got(&pool, file, 5 + FILLER), version(5, 2), "the page made before");
}

/// Verifies: [DESIGN] RULES.md D590, a capture with writers going on. A
/// page written after it began is copied first, and so is one freed. One
/// past its page is written with writers held, its overflow on a page freed
/// before, so the file is not grown by it. The new page past the file's end
/// is made room for, and the walk takes the rest. Reads see what was
/// written since, before the batch is committed and after. After a crash
/// the file holds every page as the capture began, the page freed since
/// too, and the pages written since are in no batch committed.
#[test]
fn a_capture_holds_pages_as_they_were() {
    let (disk, shadows, pool, file) = dirty(64);
    pool.free(file, PageId(4 + FILLER)).unwrap();
    let capture = begin(&shadows, &pool, file);
    assert_eq!(capture.pages.len(), 5, "all but the page past its page owed");
    put(&pool, file, 0, &version(0, 3));
    put(&pool, file, 5 + FILLER, &version(5, 3));
    pool.free(file, PageId(1)).unwrap();
    pool.capture_rest(capture).unwrap();
    assert!(pool.owed.copies.lock().unwrap().is_empty(), "every copy written");
    shadows.commit_sealed().unwrap();
    assert_eq!(got(&pool, file, 0), version(0, 3));
    assert_eq!(got(&pool, file, 2), version(2, 2));
    assert_eq!(got(&pool, file, 5 + FILLER), version(5, 3));
    drop((pool, shadows));
    crashed_holds_the_capture(&disk);
}

/// Verifies: [DESIGN] RULES.md D590. Pages owed and evicted before the walk
/// reaches them are captured as they go, kept mapped meanwhile. They read
/// back from the sealed batch as they were. Written after, they read as
/// written. After a crash they are as the capture began.
#[test]
fn evicted_pages_are_captured_as_they_go() {
    let (disk, shadows, pool, file) = dirty(8);
    let capture = begin(&shadows, &pool, file);
    assert_ne!(capture.pages.len(), 0);
    for id in 5..5 + FILLER {
        assert_eq!(got(&pool, file, id), version(id, 1));
    }
    assert_eq!(got(&pool, file, 2), version(2, 2), "read back from the sealed batch");
    put(&pool, file, 3, &version(3, 3));
    pool.capture_rest(capture).unwrap();
    assert_eq!(pool.owed.in_flight.load(std::sync::atomic::Ordering::Acquire), 0);
    shadows.commit_sealed().unwrap();
    assert_eq!(got(&pool, file, 3), version(3, 3));
    assert_eq!(got(&pool, file, 0), version(0, 2));
    drop((pool, shadows));
    crashed_holds_the_capture(&disk);
}

/// Verifies: [DESIGN] RULES.md D590, a capture given up before its batch
/// is sealed leaves every page owed dirty again, so written back as any
/// other, and nothing owed.
#[test]
fn a_capture_given_up_leaves_pages_dirty() {
    let (_disk, shadows, pool, file) = dirty(64);
    shadows.hold().unwrap();
    let capture = pool.capture(file).unwrap();
    let owed: Vec<usize> = capture.pages.iter().map(|(index, _)| *index).collect();
    pool.abandon(capture);
    shadows.release().unwrap();
    for index in owed {
        let frame = pool.frames.get(index).unwrap();
        assert!(frame.dirty.load(std::sync::atomic::Ordering::Acquire), "frame {index} dirty again");
        assert!(!frame.owed.load(std::sync::atomic::Ordering::Acquire), "frame {index} owed no more");
    }
    shadows.commit().unwrap();
    pool.sync(file, Durability::Full).unwrap();
    shadows.commit().unwrap();
    assert_eq!(got(&pool, file, 2), version(2, 2));
}

/// The bytes of the data file's side files on `disk`.
fn side_bytes(disk: &Arc<dyn FileSystem>) -> u64 {
    let sides = disk.read_dir(Path::new("/d")).unwrap().into_iter().filter(|p| p != Path::new(PATH));
    sides.map(|p| disk.open(&p, crate::disk::io::OpenMode::ReadOnly).unwrap().size().unwrap()).sum()
}

/// Verifies: [DESIGN] RULES.md D1139. The pages the walk captures are
/// written to the sealed batch's side file as it walks, a page's worth of
/// bytes or more each, not held in memory until the commit. The batch
/// committed, and a crash after, hold them as they were.
#[test]
fn captures_go_to_the_side_file() {
    let (disk, shadows, pool, file) = dirty(64);
    let capture = begin(&shadows, &pool, file);
    let owed = u64::try_from(capture.pages.len()).unwrap();
    let before = side_bytes(&disk);
    pool.capture_rest(capture).unwrap();
    assert!(side_bytes(&disk) >= before + owed * u64::from(PAGE), "{owed} pages captured to disk");
    shadows.commit_sealed().unwrap();
    drop((pool, shadows));
    crashed_holds_the_capture(&disk);
}

/// Verifies: [DESIGN] RULES.md D590, D1139, D3490. Checkpoints taken
/// round after round each capture only the pages written since the one
/// before, not every page written since the pool opened. Each commit
/// leaves no side file behind, and the sealed batch's side file is as
/// large each round as what that round wrote, so nothing a checkpoint
/// committed is carried into the next or grows the side files round over
/// round.
#[test]
fn each_checkpoint_captures_only_what_was_written_since_the_last() {
    let (disk, shadows, pool, file) = dirty(64);
    let mut sealed = Vec::new();
    for round in 0..5_u8 {
        if round > 0 {
            for id in 1..4 {
                put(&pool, file, id, &version(id, round + 2));
            }
        }
        let capture = begin(&shadows, &pool, file);
        let owed = capture.pages.len();
        pool.capture_rest(capture).unwrap();
        sealed.push(side_bytes(&disk));
        shadows.commit_sealed().unwrap();
        assert_eq!(side_bytes(&disk), 0, "round {round}: the committed side file is removed");
        if round > 0 {
            assert_eq!(owed, 3, "round {round}: the pages written since the last checkpoint");
        }
    }
    assert!(sealed[2..].iter().all(|&bytes| bytes == sealed[1]), "the same each round: {sealed:?}");
    for id in 1..4 {
        assert_eq!(got(&pool, file, id), version(id, 6), "page {id}");
    }
}
