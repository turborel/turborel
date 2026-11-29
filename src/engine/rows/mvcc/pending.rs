//! \[DESIGN\] The rows of the versions awaiting collection, read as they
//! are pulled (RULES.md D29, D38). An index build reads the versions it
//! needs entries for, and a checkpoint those whose entries recovery takes
//! back. The garbage lists are copied a segment at a time, the lock on them
//! taken for each, so commits adding garbage wait for one segment at most.
//! Each version is read as its row is pulled. The reader's
//! caller holds collection of the table back meanwhile (`TableLock`), so
//! no list it reads is removed.

use std::collections::VecDeque;
use std::sync::Arc;

use super::Dead;
use super::lists::decode_dead;
use crate::engine::rows::RowTable;
use crate::error::Result;
use crate::storage::{Garbage, Kept, Row, RowId};
use crate::sync::lock_builtin;
use crate::txn::Timestamp;

/// Which versions a reader takes, given when each became garbage and
/// whether its transaction made it itself.
type Keep = Box<dyn Fn(Timestamp, bool) -> bool + Send>;

/// The reader. It holds the timestamps of the garbage lists it reads,
/// where it is among them, and the versions of the segment last copied.
struct Pending {
    table: Arc<RowTable>,
    keep: Keep,
    columns: Option<Vec<usize>>,
    timestamps: Vec<Timestamp>,
    at: usize,
    segment: usize,
    buffer: VecDeque<(Timestamp, Dead)>,
}

impl RowTable {
    /// The rows of the versions awaiting collection that `keep` takes, as
    /// they are pulled, `columns` decoded, or all.
    pub(in crate::engine::rows) fn pending(self: &Arc<Self>, keep: Keep, columns: Option<&[usize]>) -> Garbage {
        let timestamps = lock_builtin(&self.versions.garbage).keys().copied().collect();
        let columns = columns.map(<[usize]>::to_vec);
        Box::new(Pending { table: Arc::clone(self), keep, columns, timestamps, at: 0, segment: 0, buffer: VecDeque::new() })
    }
}

impl RowTable {
    /// The large objects awaiting collection (`Dead::Objects`), each list's
    /// segments copied one at a time.
    pub(in crate::engine::rows) fn pending_objects(&self) -> Result<Vec<u64>> {
        let mut ids = Vec::new();
        if self.lobs.columns().is_empty() {
            return Ok(ids);
        }
        let timestamps: Vec<Timestamp> = lock_builtin(&self.versions.garbage).keys().copied().collect();
        for at in timestamps {
            let mut segment = 0_usize;
            while let Some(items) = self.garbage_segment(at, segment)? {
                segment = segment.saturating_add(1);
                ids.extend(
                    items.into_iter().filter_map(|item| if let Dead::Objects(dropped) = item { Some(dropped) } else { None }).flatten(),
                );
            }
        }
        Ok(ids)
    }

    /// Segment `segment` of the garbage list of `at`, copied; none past
    /// its last, or if it is gone.
    fn garbage_segment(&self, at: Timestamp, segment: usize) -> Result<Option<Vec<Dead>>> {
        let mut garbage = lock_builtin(&self.versions.garbage);
        let Some(list) = garbage.get_mut(&at).filter(|list| segment < list.segments()) else { return Ok(None) };
        list.segment(segment, &decode_dead).map(Some)
    }
}

impl Pending {
    /// Copies segments until one holds a version it takes, and answers
    /// whether one did.
    fn fill(&mut self) -> Result<bool> {
        while let Some(&at) = self.timestamps.get(self.at) {
            let items = {
                let mut garbage = lock_builtin(&self.table.versions.garbage);
                let Some(list) = garbage.get_mut(&at).filter(|list| self.segment < list.segments()) else {
                    (self.at, self.segment) = (self.at.saturating_add(1), 0);
                    continue;
                };
                list.segment(self.segment, &decode_dead)?
            };
            self.segment = self.segment.saturating_add(1);
            let keep = &self.keep;
            self.buffer.extend(items.into_iter().filter(|item| own(item).is_some_and(|own| keep(at, own))).map(|item| (at, item)));
            if !self.buffer.is_empty() {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

impl Iterator for Pending {
    type Item = Result<(RowId, Row, Kept)>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(item) = self.buffer.pop_front() {
                match self.table.garbage_row(item, self.columns.as_deref()) {
                    Ok(Some(row)) => return Some(Ok(row)),
                    Ok(None) => continue,
                    Err(e) => return Some(Err(e)),
                }
            }
            match self.fill() {
                Ok(true) => {}
                Ok(false) => return None,
                Err(e) => {
                    self.at = usize::MAX;
                    return Some(Err(e));
                }
            }
        }
    }
}

/// Whether the version garbage `item` supersedes was its transaction's
/// own; none if it is no version.
fn own(item: &Dead) -> Option<bool> {
    match item {
        Dead::Own(..) => Some(true),
        Dead::Older(..) => Some(false),
        Dead::Deletion(_) | Dead::Undone(_) | Dead::Objects(_) => None,
    }
}
