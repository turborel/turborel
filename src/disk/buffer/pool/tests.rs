//! Unit tests of freeing a page whose frame is held. A latch or a pin
//! another thread holds for a moment is waited out (RULES.md D2831). Of
//! a page read over the buffer a frame's last page left (RULES.md D3841).
//! And of a frame given up as its page will not be read again (RULES.md
//! D3854).

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc;

use super::*;
use crate::disk::encoding::Pipeline;
use crate::disk::memory::MemoryFileSystem;
use crate::hash::HashFunction;
use crate::hash::crc::{CRC32_ISCSI, Crc};

/// The frame holding page `id` of `file`, found by the page table, as two
/// pages' hints may share a slot.
fn frame_of(pool: &BufferPool, file: FileId, id: PageId) -> &Frame {
    let key = Key { file, id: id.0 };
    let index = *pool.map(key).unwrap().get(&key).unwrap();
    pool.frames.get(index).unwrap()
}

/// The answer of a free of page `id` of `file` on a thread of its own,
/// while this one holds its frame until the free is seen waiting for it,
/// when `let_go` lets it go. A free that refuses the page answers first.
fn freed_while_held(pool: &BufferPool, (file, id): (FileId, PageId), let_go: impl FnOnce()) -> Result<()> {
    let waits = pool.counts().held_waits;
    std::thread::scope(|threads| {
        let (told, answer) = mpsc::channel();
        threads.spawn(move || told.send(pool.free(file, id)).unwrap());
        let answered = loop {
            if let Ok(freed) = answer.try_recv() {
                break Some(freed);
            }
            if pool.counts().held_waits > waits {
                break None;
            }
            std::thread::yield_now();
        };
        let_go();
        answered.unwrap_or_else(|| answer.recv().unwrap())
    })
}

/// Verifies: [DESIGN] RULES.md D2831. A page whose frame another thread
/// latches, as a read whose stale hint names the frame latches it while it
/// looks, is freed once the latch is let go, the free waiting for it
/// meanwhile. So is a page whose frame another thread pins, as a read of a
/// page still mapped to the frame pins it until it sees the page is not its
/// own. Each freed page is gone from the pager. Regression test (R-TEST-7).
/// A free refused a page whose frame it found latched or pinned at once,
/// so a grouping run in parallel that spilled failed now and then, as its
/// threads freed the pages of their runs in one area while the others read
/// and wrote theirs.
#[test]
fn a_free_waits_out_a_latch_or_a_pin_another_thread_holds() {
    let hash: Arc<dyn HashFunction> = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
    let pager = Pager::create(&MemoryFileSystem::new(), Path::new("/f"), hash, Pipeline::none(), 4096).unwrap();
    let pool = BufferPool::new(4, Box::new(Clock::new(4))).unwrap();
    let file = pool.add_pager(Arc::new(pager));
    let (a, b) = (pool.new_page(file).unwrap().0, pool.new_page(file).unwrap().0);
    let looking = frame_of(&pool, file, a).content.read().unwrap();
    let latched = freed_while_held(&pool, (file, a), move || drop(looking));
    assert!(latched.is_ok(), "freed once the latch was let go: {latched:?}");
    let frame = frame_of(&pool, file, b);
    frame.pins.fetch_add(1, Ordering::AcqRel);
    let pinned = freed_while_held(&pool, (file, b), move || drop(Pin(frame)));
    assert!(pinned.is_ok(), "freed once the pin was let go: {pinned:?}");
    for id in [a, b] {
        assert_eq!(pool.read(file, id.0).err().map(|e| e.code), Some(Code::Api), "page {} freed in the pager", id.0);
    }
}

/// Verifies: [DESIGN] RULES.md D474, D3841. A pool of one frame reads each
/// page over the buffer the page before left in it, a long page with
/// overflow, a short plain one and a long one again, and gives each its
/// content exactly, none of the bytes left before it. A page allocated in
/// a frame that held a longer one has no content.
#[test]
fn a_page_read_over_a_frame_s_buffer_is_its_content_alone() {
    let hash: Arc<dyn HashFunction> = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
    let pager = Pager::create(&MemoryFileSystem::new(), Path::new("/f"), hash, Pipeline::none(), 4096).unwrap();
    let pool = BufferPool::new(1, Box::new(Clock::new(1))).unwrap();
    let file = pool.add_pager(Arc::new(pager));
    let long: Vec<u8> = (0..10_000_u32).map(|n| u8::try_from(n.checked_rem(251).unwrap()).unwrap()).collect();
    let contents = [long.clone(), vec![7_u8; 100], long.iter().rev().copied().collect::<Vec<u8>>()];
    let mut ids = Vec::new();
    for content in &contents {
        let (id, mut page) = pool.new_page(file).unwrap();
        page.extend_from_slice(content);
        ids.push(id);
    }
    for _ in 0..2_u8 {
        for (id, content) in ids.iter().zip(&contents) {
            assert_eq!(&*pool.read(file, id.0).unwrap(), content.as_slice(), "page {}", id.0);
        }
    }
    let (fresh, page) = pool.new_page(file).unwrap();
    assert!(page.is_empty(), "page {} new, in the frame of a longer one", fresh.0);
}

/// Verifies: [DESIGN] RULES.md D3854. A clean page forgotten gives its
/// frame back to the empty ones, the page kept in its file and read again
/// whole. A page made dirty, or one whose frame is pinned, keeps its frame,
/// as forgetting waits for no one and writes nothing back.
#[test]
fn a_page_forgotten_gives_up_its_frame_if_clean_and_not_held() {
    let hash: Arc<dyn HashFunction> = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
    let pager = Pager::create(&MemoryFileSystem::new(), Path::new("/f"), hash, Pipeline::none(), 4096).unwrap();
    let pool = BufferPool::new(4, Box::new(Clock::new(4))).unwrap();
    let file = pool.add_pager(Arc::new(pager));
    let [a, b, c] = [1_u8, 2, 3].map(|n| {
        let (id, mut page) = pool.new_page(file).unwrap();
        page.extend_from_slice(&[n; 100]);
        id
    });
    pool.flush().unwrap();
    let held = |id: PageId| pool.map(Key { file, id: id.0 }).unwrap().contains_key(&Key { file, id: id.0 });
    let empty = lock_builtin(&pool.empty).len();
    pool.forget(file, a.0);
    assert!(!held(a), "a clean page's frame given up");
    assert_eq!(lock_builtin(&pool.empty).len(), empty.checked_add(1).unwrap());
    pool.write(file, b).unwrap().push(9);
    pool.forget(file, b.0);
    assert!(held(b), "a dirty page keeps its frame");
    let frame = frame_of(&pool, file, c);
    frame.pins.fetch_add(1, Ordering::AcqRel);
    pool.forget(file, c.0);
    assert!(held(c), "a pinned page keeps its frame");
    drop(Pin(frame));
    assert_eq!(&*pool.read(file, a.0).unwrap(), &[1_u8; 100][..], "a page forgotten read again whole");
    assert_eq!(pool.read(file, b.0).unwrap().len(), 101);
}
