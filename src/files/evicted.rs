//! \[DESIGN\] The file a database closes to open another past
//! FILES.MAX_OPEN (RULES.md D56), and the order it tries them in (RULES.md
//! D591, D3690).

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::{Handle, Registry};
use crate::error::SqlError;

impl Registry {
    /// Closes an open file other than `asking` that no one reads or writes
    /// now. Of those without writes not yet synced, it closes the one used
    /// least recently. Else, of those with, it closes the one used least
    /// recently whose sync succeeds. It returns whether it closed one, and
    /// adds to `failed` each sync's failure new to its file.
    pub(super) fn evict(&self, asking: u64, failed: &mut Vec<SqlError>) -> bool {
        let mut handles: Vec<(u64, Arc<Handle>)> =
            self.locked().iter().filter(|(id, _)| **id != asking).filter_map(|(id, h)| Some((*id, h.upgrade()?))).collect();
        in_eviction_order(&mut handles, |h| (h.dirty.load(Ordering::Acquire), h.used.load(Ordering::Relaxed)));
        for (_, handle) in handles {
            let closing = handle.close_if_idle(true);
            failed.extend(closing.failed);
            if closing.closed {
                return true;
            }
        }
        false
    }
}

/// \[DESIGN\] Sorts `handles` in the order `evict` tries them, by what
/// `key` reads of each, whether it has writes not yet synced and when it
/// was used last, then by its id (RULES.md D3690). Other threads stamp a
/// file's use and mark its writes while the sort runs. So each key is read
/// once, before the sort compares any. A key read again at each comparison
/// could change between two of them, which no total order allows, and the
/// standard library's sort then panics.
pub(super) fn in_eviction_order(handles: &mut [(u64, Arc<Handle>)], mut key: impl FnMut(&Handle) -> (bool, u64)) {
    handles.sort_by_cached_key(|(id, h)| {
        let (dirty, used) = key(h);
        (dirty, used, *id)
    });
}
