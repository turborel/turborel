//! \[EXTENSION\] A scan of a table's own rows split into morsels, counted
//! in the table's counts (TABLE_ACTIVITY, RULES.md D2681). Each morsel adds
//! the rows it read to the table's rows read as its read ends, on the
//! stripe of the thread that read it. The scan is counted once, as its
//! first morsel is opened, so a split never read, as one of a pipeline
//! that gives way to a plan run alone, counts nothing, and the scan that
//! plan then runs counts itself.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::exec::scan::batch_rows;
use crate::storage::{Batches, Conjunct, Cuts, Rows, Split, VettedBatches};
use crate::txn::{TableLock, counted_scan};

/// \[EXTENSION\] A split whose morsels are counted, as the module says.
struct Tallied {
    /// The split counted.
    split: Arc<dyn Split>,
    /// The lock of the table it reads, which keeps the table's counts.
    lock: Arc<TableLock>,
    /// Whether a morsel of it, or of a split it was told, was opened.
    begun: Arc<AtomicBool>,
}

/// `split`, of the table whose lock is `lock`, its morsels counted in the
/// table's counts. A split of no lock is left as it is.
pub(super) fn tallied(split: Arc<dyn Split>, lock: Option<&Arc<TableLock>>) -> Arc<dyn Split> {
    match lock {
        Some(lock) => Arc::new(Tallied { split, lock: Arc::clone(lock), begun: Arc::default() }),
        None => split,
    }
}

impl Tallied {
    /// The table's lock, with 1 scan begun of the first morsel opened and
    /// 0 of every other. The flag is read before it is set, so morsels
    /// opened after the first share no line by writing it.
    fn table(&self) -> (Arc<TableLock>, u64) {
        let first = if self.begun.load(Ordering::Relaxed) { false } else { !self.begun.swap(true, Ordering::Relaxed) };
        (Arc::clone(&self.lock), u64::from(first))
    }
}

impl Split for Tallied {
    fn morsels(&self) -> usize {
        self.split.morsels()
    }

    fn morsel(&self, n: usize) -> Rows {
        Box::new(counted_scan(self.split.morsel(n), None, |_| 1, Some(self.table())))
    }

    fn morsel_batches(&self, n: usize, late: &[usize]) -> Option<Batches> {
        let batches = self.split.morsel_batches(n, late)?;
        Some(Box::new(counted_scan(batches, None, batch_rows, Some(self.table()))))
    }

    fn morsel_measured(&self, n: usize, asked: (&[usize], &[usize])) -> Option<Batches> {
        let batches = self.split.morsel_measured(n, asked)?;
        Some(Box::new(counted_scan(batches, None, batch_rows, Some(self.table()))))
    }

    fn morsel_vetted(&self, n: usize, asked: (&[usize], &[usize])) -> Option<VettedBatches> {
        let batches = self.split.morsel_vetted(n, asked)?;
        Some(Box::new(counted_scan(batches, None, |(batch, _)| batch_rows(batch), Some(self.table()))))
    }

    fn told(&self, more: Conjunct) -> Option<Arc<dyn Split>> {
        let split = self.split.told(more)?;
        Some(Arc::new(Tallied { split, lock: Arc::clone(&self.lock), begun: Arc::clone(&self.begun) }))
    }

    fn cuts(&self) -> Option<Cuts> {
        self.split.cuts()
    }
}
