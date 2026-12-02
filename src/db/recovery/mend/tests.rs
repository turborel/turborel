//! Unit tests of how mending takes back an index's entries on the
//! database's workers (RULES.md R-TEST-1).

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::ThreadId;

use super::*;
use crate::index::{Entries, KeyOrder, Probe};
use crate::value::Value;

/// An index holding one entry of each row, which notes the thread and the
/// row of each removal. If `shaped`, it holds its change of shape back
/// when asked, and notes each hold, removal and change of shape made.
struct Noted {
    held: Mutex<HashSet<RowId>>,
    removed: Mutex<Vec<(ThreadId, RowId)>>,
    shaped: bool,
    steps: Mutex<Vec<&'static str>>,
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
        locked(&self.steps).push("remove");
        Ok(())
    }
    fn hold_shape(&self) -> bool {
        if self.shaped {
            locked(&self.steps).push("hold");
        }
        self.shaped
    }
    fn reshape_held(&self, _threads: usize) -> Result<()> {
        locked(&self.steps).push("reshape");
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

/// An index holding one entry of each row of `held`, noting removals, that
/// holds its change of shape back if `shaped`.
fn noted(held: &HashSet<RowId>, shaped: bool) -> Arc<Noted> {
    Arc::new(Noted { held: Mutex::new(held.clone()), removed: Mutex::new(Vec::new()), shaped, steps: Mutex::new(Vec::new()) })
}

/// A batch taking back on four workers from `indexes`, each holding the
/// rows of 0..400 but each third, given every row's entry in each, from
/// the last row to the first, then made.
fn taken_back(indexes: &[Arc<Noted>]) {
    let mut batch = Batch::taking(4, usize::MAX, usize::MAX);
    let slots: Vec<usize> = indexes
        .iter()
        .zip(["T_V", "T_W"])
        .map(|(index, name)| {
            let as_index: Arc<dyn Index> = Arc::<Noted>::clone(index);
            batch.slot(&desc(name), &as_index)
        })
        .collect();
    for row in (0..400).rev() {
        for &slot in &slots {
            batch.push(Wanted { slot, key: Key(vec![Value::Null]), row, read: (row, hints::NO_LEAF) }).unwrap();
        }
    }
    batch.run().unwrap();
}

/// The rows of 0..400 but each third.
fn rows_held() -> HashSet<RowId> {
    (0..400).filter(|r| r % 3 != 0).collect()
}

/// Verifies: [DESIGN] RULES.md D1497, D814, D57. A batch taking back on
/// four workers from indexes that cannot hold their change of shape back
/// looks its entries up on all of them, and takes back the entries each
/// index holds by one worker alone, in the order the batch met them,
/// whatever the workers' order. Rows not held need nothing.
#[test]
fn each_index_has_its_entries_taken_back_by_one_worker_in_order() {
    let held = rows_held();
    let indexes = [noted(&held, false), noted(&held, false)];
    taken_back(&indexes);
    let wanted: Vec<RowId> = (0..400).rev().filter(|r| held.contains(r)).collect();
    for index in &indexes {
        let removed = index.removed.lock().unwrap().clone();
        let threads: HashSet<ThreadId> = removed.iter().map(|(on, _)| *on).collect();
        assert_eq!(threads.len(), 1, "an index's removals on one worker");
        let order: Vec<RowId> = removed.iter().map(|(_, row)| *row).collect();
        assert_eq!(order, wanted, "the entries held, in the batch's order");
        assert!(index.held.lock().unwrap().is_empty(), "nothing left held");
    }
}

/// Verifies: [DESIGN] RULES.md D1497, D814. A batch taking back on four
/// workers from an index that holds its change of shape back holds it
/// before any removal, takes back the entries it holds on several
/// workers, and makes the change held back once, after every removal, on
/// the thread mending. An index beside it that cannot is taken back by
/// one worker, as before. Regression test (R-TEST-7). Every worker took
/// back the entries it looked up in one tree beside each other, each
/// removal free to take a leaf out, so the pages a B-link tree freed hung
/// on how the threads met. A database's room then differed from one open
/// to the next, and a simulated run of real databases was not made again
/// from its seed.
#[test]
fn an_index_holding_its_shape_back_is_taken_back_on_every_worker_and_reshaped_after() {
    let held = rows_held();
    let indexes = [noted(&held, true), noted(&held, false)];
    taken_back(&indexes);
    let [shaped, alone] = &indexes;
    let steps = locked(&shaped.steps).clone();
    assert_eq!(steps.first(), Some(&"hold"), "held before any removal");
    assert_eq!(steps.last(), Some(&"reshape"), "reshaped after every removal");
    assert_eq!(steps.iter().filter(|s| **s == "reshape").count(), 1, "reshaped once");
    let removed = locked(&shaped.removed).clone();
    let threads: HashSet<ThreadId> = removed.iter().map(|(on, _)| *on).collect();
    assert!(threads.len() > 1, "removals on several workers");
    assert_eq!(removed.iter().map(|(_, row)| *row).collect::<HashSet<_>>(), held, "every entry held taken back");
    assert!(locked(&shaped.held).is_empty(), "nothing left held");
    let alone_threads: HashSet<ThreadId> = locked(&alone.removed).iter().map(|(on, _)| *on).collect();
    assert_eq!(alone_threads.len(), 1, "the other index's removals on one worker");
    assert_eq!(locked(&alone.steps).iter().filter(|s| **s != "remove").count(), 0, "the other held nothing back");
}
