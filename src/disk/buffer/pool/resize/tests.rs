//! Unit tests of a pool's size changed while it runs (RULES.md D2521,
//! R-TEST-1, R-TEST-2). A pool grows and shrinks in place, within its
//! budget, and never takes a page from what holds it.

use std::path::Path;
use std::sync::Arc;

use crate::disk::buffer::{BufferPool, FileId};
use crate::disk::encoding::Pipeline;
use crate::disk::memory::MemoryFileSystem;
use crate::disk::pager::{PageId, Pager};
use crate::error::Code;
use crate::hash::HashFunction;
use crate::hash::crc::{CRC32_ISCSI, Crc};
use crate::memory::MemoryBudget;

const PAGE: usize = 4096;

/// A pool of `frames` frames of a budget of `budget` frames, over a data
/// file of `pages` pages, each holding its number.
fn pool_of(frames: usize, budget: usize, pages: u8) -> (Arc<MemoryBudget>, BufferPool, FileId, Vec<PageId>) {
    let hash: Arc<dyn HashFunction> = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
    let file_pages = Pager::create(&MemoryFileSystem::new(), Path::new("/p"), hash, Pipeline::none(), 4096).unwrap();
    let budget = MemoryBudget::new(budget.saturating_mul(PAGE));
    let pool = BufferPool::in_budget(&budget, (frames.saturating_mul(PAGE), PAGE), "the pool").unwrap();
    let file = pool.add_pager(Arc::new(file_pages));
    let ids = (0..pages)
        .map(|n| {
            let (id, mut held) = pool.new_page(file).unwrap();
            held.push(n);
            id
        })
        .collect();
    (budget, pool, file, ids)
}

/// Whether every page of `ids` reads its number.
fn all_read(pool: &BufferPool, file: FileId, ids: &[PageId]) -> bool {
    ids.iter().enumerate().all(|(n, id)| pool.read(file, id.0).unwrap().first() == u8::try_from(n).ok().as_ref())
}

/// Verifies: [DESIGN] RULES.md D2521. A pool grows at once, its budget's
/// share with it, and fills the frames it grew by. A growth the budget
/// cannot grant is refused (SQLCODE -918) and leaves the pool as it was.
/// Every page reads as written throughout.
#[test]
fn a_pool_grows_in_place_within_its_budget() {
    let (budget, pool, file, ids) = pool_of(4, 64, 12);
    assert!(all_read(&pool, file, &ids));
    pool.resize(40 * PAGE).unwrap();
    assert_eq!((pool.frames(), budget.reserved()), (40, 40 * PAGE));
    assert!(all_read(&pool, file, &ids));
    let misses = pool.counts().misses;
    assert!(all_read(&pool, file, &ids), "every page held now");
    assert_eq!(pool.counts().misses, misses, "no page read again");
    assert_eq!(pool.resize(65 * PAGE).err().map(|e| e.code), Some(Code::Resources));
    assert_eq!((pool.frames(), budget.reserved()), (40, 40 * PAGE), "as it was");
}

/// Verifies: [DESIGN] RULES.md D2521. A pool shrinks at once, its budget's
/// share given back. A page held past the bound stays held and readable,
/// and its frame is let go once let go itself and proposed. Pages dirty
/// past the bound are written back, never lost. Grown again, it fills the
/// frames let go. A pool made of a count of frames keeps its size
/// (SQLCODE -910).
#[test]
fn a_pool_shrinks_without_taking_a_page_held() {
    let (budget, pool, file, ids) = pool_of(16, 64, 16);
    let held = pool.read(file, ids[15].0).unwrap();
    pool.resize(4 * PAGE).unwrap();
    assert_eq!((pool.frames(), budget.reserved()), (4, 4 * PAGE));
    assert_eq!(held.first(), Some(&15), "held through the shrink");
    drop(held);
    assert!(all_read(&pool, file, &ids), "every page, dirty ones written back");
    pool.flush().unwrap();
    assert!(all_read(&pool, file, &ids), "and again, read through four frames");
    pool.resize(16 * PAGE).unwrap();
    assert!(all_read(&pool, file, &ids));
    let made = BufferPool::new(2, Box::new(crate::disk::buffer::Clock::new(2))).unwrap();
    assert_eq!(made.resize(PAGE).err().map(|e| e.code), Some(Code::Api));
}

/// Verifies: [DESIGN] RULES.md D2521, D38. A claim that finds every frame
/// below a shrunk bound held takes a frame let go back, rather than refuse
/// the page a statement needs. A pool never shrunk refuses it as before
/// (SQLCODE -918).
#[test]
fn a_shrunk_pool_lends_a_frame_rather_than_refuse() {
    let (_budget, pool, file, ids) = pool_of(4, 64, 4);
    pool.flush().unwrap();
    pool.resize(PAGE).unwrap();
    let held = pool.read(file, ids[0].0).unwrap();
    assert_eq!(pool.read(file, ids[1].0).unwrap().first(), Some(&1), "lent a frame");
    drop(held);
    let (_spare, small, small_file, small_ids) = pool_of(1, 64, 1);
    let _held = small.write(small_file, small_ids[0]).unwrap();
    assert_eq!(small.new_page(small_file).err().map(|e| e.code), Some(Code::Resources));
}

/// Verifies: [DESIGN] RULES.md D2521. Threads reading every page while
/// the pool is shrunk and grown again, over and over, each read its page
/// whole, and none is refused.
#[test]
fn reads_under_load_go_on_as_the_pool_changes() {
    let (_budget, pool, file, ids) = pool_of(32, 64, 32);
    pool.flush().unwrap();
    std::thread::scope(|threads| {
        for _ in 0..4_u8 {
            threads.spawn(|| (0..50_u8).all(|_| all_read(&pool, file, &ids)));
        }
        for round in 0..50_usize {
            pool.resize(PAGE.saturating_mul(round.checked_rem(30).unwrap().saturating_add(2))).unwrap();
        }
    });
    assert!(all_read(&pool, file, &ids));
}
