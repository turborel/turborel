//! Unit tests of how mending takes back an index's entries on the
//! database's workers (RULES.md R-TEST-1).

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::ThreadId;

use super::*;
use crate::index::{Entries, KeyOrder, Probe};
use crate::value::Value;

/// An index holding one entry of each row, which notes the thread and the
/// row of each removal.
struct Noted {
    held: Mutex<HashSet<RowId>>,
    removed: Mutex<Vec<(ThreadId, RowId)>>,
}

/// `mutex`, locked, a poisoned one as it was left.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Index for Noted {
    fn insert(&self, _key: Key, row: RowId) -> Result<()> {
        locked(&self.held).insert(row);
        Ok(())
    }
    fn remove(&self, _key: &Key, row: RowId) -> Result<()> {
        locked(&self.held).remove(&row);
        locked(&self.removed).push((std::thread::current().id(), row));
        Ok(())
    }
    fn rows(&self, _key: &Key) -> Result<Vec<RowId>> {
        Ok(locked(&self.held).iter().copied().collect())
    }
    fn estimate(&self, _probe: &Probe) -> Option<usize> {
        None
    }
    fn search(self: Arc<Self>, _probe: &Probe, _order: KeyOrder) -> Entries {
        Box::new(std::iter::empty())
    }
}

/// The description of an index `name` of one column.
fn desc(name: &str) -> IndexDesc {
    IndexDesc {
        name: name.to_owned(),
        table: QualifiedName { auth: "APP".to_owned(), ident: "T".to_owned() },
        columns: vec![0],
        method: "btree".to_owned(),
        unique: false,
        options: Vec::new(),
        collations: Vec::new(),
        nulls: false,
        expressions: Vec::new(),
    }
}

/// Verifies: [DESIGN] RULES.md D1497, D814, D57. A batch taking back on
/// four workers looks its entries up on them, and takes back each one held
/// on the thread mending, in the order the batch met them, whatever the
/// workers' order. Rows not held need nothing. Regression test (R-TEST-7).
/// The workers took the entries back beside each other's look ups, so the
/// pages a B-link tree freed hung on how the threads met. A database's room
/// then differed from one open to the next, and a simulated run of real
/// databases was not made again from its seed.
#[test]
fn entries_held_are_taken_back_on_the_mending_thread_in_order() {
    let held: HashSet<RowId> = (0..400).filter(|r| r % 3 != 0).collect();
    let index = Arc::new(Noted { held: Mutex::new(held.clone()), removed: Mutex::new(Vec::new()) });
    let as_index: Arc<dyn Index> = Arc::<Noted>::clone(&index);
    let mut batch = Batch::taking(4, usize::MAX);
    let slot = batch.slot(&desc("T_V"), &as_index);
    for row in (0..400).rev() {
        batch.push(Wanted { slot, key: Key(vec![Value::Null]), row, read: (row, hints::NO_LEAF) }).unwrap();
    }
    batch.run().unwrap();
    let me = std::thread::current().id();
    let removed = index.removed.lock().unwrap().clone();
    assert!(removed.iter().all(|(on, _)| *on == me), "every removal on the mending thread");
    let order: Vec<RowId> = removed.iter().map(|(_, row)| *row).collect();
    let wanted: Vec<RowId> = (0..400).rev().filter(|r| held.contains(r)).collect();
    assert_eq!(order, wanted, "the entries held, in the batch's order");
    assert!(index.held.lock().unwrap().is_empty(), "nothing left held");
}
