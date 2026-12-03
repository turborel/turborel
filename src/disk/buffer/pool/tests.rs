//! Unit tests of freeing a page whose frame is held. A latch another thread
//! holds for a moment is waited out, and a pin is refused (RULES.md D2831).

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc;

use super::*;
use crate::disk::encoding::Pipeline;
use crate::disk::memory::MemoryFileSystem;
use crate::hash::HashFunction;
use crate::hash::crc::{CRC32_ISCSI, Crc};

/// Verifies: [DESIGN] RULES.md D2831. A page whose frame another thread
/// latches, as a read whose stale hint names the frame latches it while it
/// looks, is freed once that latch is let go, the free waiting for it
/// meanwhile. A page pinned is still refused at once (SQLCODE -910), with
/// no wait, and freed once the pin is let go. Regression test (R-TEST-7).
/// A free refused a page whose frame it found latched, so a grouping run
/// in parallel that spilled failed now and then, as its threads freed the
/// pages of their runs in one area while the others read theirs.
#[test]
fn a_free_waits_out_a_latch_another_thread_holds_and_refuses_a_pin() {
    let hash: Arc<dyn HashFunction> = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
    let pager = Pager::create(&MemoryFileSystem::new(), Path::new("/f"), hash, Pipeline::none(), 4096).unwrap();
    let pool = BufferPool::new(4, Box::new(Clock::new(4))).unwrap();
    let file = pool.add_pager(Arc::new(pager));
    let (a, b) = (pool.new_page(file).unwrap().0, pool.new_page(file).unwrap().0);
    // Its frame by the page table, as two pages' hints may share a slot.
    let key = Key { file, id: a.0 };
    let index = *pool.map(key).unwrap().get(&key).unwrap();
    let (frame, shared) = (pool.frames.get(index).unwrap(), &pool);
    let freed = std::thread::scope(|threads| {
        let looking = frame.content.read().unwrap();
        let (told, answer) = mpsc::channel();
        threads.spawn(move || told.send(shared.free(file, a)).unwrap());
        // The latch is let go once the free is seen waiting for it. A free
        // that refuses the page answers first.
        let answered = loop {
            if let Ok(freed) = answer.try_recv() {
                break Some(freed);
            }
            if pool.counts().held_waits > 0 {
                break None;
            }
            std::thread::yield_now();
        };
        drop(looking);
        answered.unwrap_or_else(|| answer.recv().unwrap())
    });
    assert!(freed.is_ok(), "freed once the latch was let go: {freed:?}");
    let waits = pool.counts().held_waits;
    let held = pool.write(file, b).unwrap();
    assert_eq!(pool.free(file, b).err().map(|e| e.code), Some(Code::Api), "a page pinned is refused");
    assert_eq!(pool.counts().held_waits, waits, "at once");
    drop(held);
    assert!(pool.free(file, b).is_ok(), "and freed once let go");
}
