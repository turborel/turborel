//! Unit tests of the yielding holders of a budget (`yielding.rs`,
//! RULES.md D3858).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::super::{MemoryBudget, Reservation};
use super::Yields;
use crate::error::Code;
use crate::sync::lock_builtin;

/// A cache of reservations of a budget that gives them back when asked,
/// unless it is busy.
struct Cache {
    held: Mutex<Vec<Reservation>>,
    busy: AtomicBool,
}

impl Yields for Cache {
    fn give_back(&self, bytes: usize) -> usize {
        if self.busy.load(Ordering::Acquire) {
            return 0;
        }
        let mut held = lock_builtin(&self.held);
        let mut given = 0_usize;
        while given < bytes {
            let Some(one) = held.pop() else { break };
            given = given.saturating_add(one.bytes());
        }
        given
    }
}

/// Verifies: [DESIGN] RULES.md D3858. A reservation the limit refuses
/// asks the yielding holders to give back what it is short of and is
/// granted of what they gave. A holder gives back no more than it is
/// asked for, one busy gives nothing and the reservation is refused
/// (SQLCODE -918), and one dropped is passed over.
#[test]
fn a_refused_reservation_takes_what_the_caches_give_back() {
    let budget = MemoryBudget::new(100);
    let cache = Arc::new(Cache { held: Mutex::new(Vec::new()), busy: AtomicBool::new(false) });
    for _ in 0_u32..4 {
        let one = budget.reserve(20, "cached").unwrap();
        lock_builtin(&cache.held).push(one);
    }
    let holder: Arc<dyn Yields> = cache.clone();
    budget.register_yielding(Arc::downgrade(&holder));
    let work = budget.reserve(50, "work").unwrap();
    assert_eq!((budget.reserved(), lock_builtin(&cache.held).len()), (90, 2), "two of the cache's given back");
    cache.busy.store(true, Ordering::Release);
    assert_eq!(budget.reserve(30, "more").err().map(|e| e.code), Some(Code::Resources), "a busy holder gives nothing");
    cache.busy.store(false, Ordering::Release);
    let more = budget.reserve(30, "more").unwrap();
    assert_eq!((budget.reserved(), lock_builtin(&cache.held).len()), (100, 1));
    let kept = std::mem::take(&mut *lock_builtin(&cache.held));
    drop(holder);
    drop(cache);
    assert!(budget.reserve(1, "past").is_err(), "a dropped holder is passed over");
    drop((work, more, kept));
}
