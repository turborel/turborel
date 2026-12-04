//! \[DESIGN\] A key's values. They are read as they are taken, a page of
//! its bucket's chain at a time, then its tree's if it has one
//! (`hash/overflow.rs`). A key of more values than memory holds is so read
//! whole. That happens when a spill area's table is probed by a key most of
//! a hash join's right rows have (RULES.md D38), and when an index's key of
//! many rows is read (`index/hash.rs`).
//!
//! The table's shape is held while they are read, as a scan's is
//! (`hash/scan.rs`). No split, merge or move of a key's entries moves
//! entries between pages, or frees a page or a tree, meanwhile. A writer
//! adds an entry to the chain's last page, or a page after it, and a remove
//! takes one from its page or its tree alone. So an entry there throughout
//! is given once. One added or removed meanwhile may or may not be.

use std::collections::VecDeque;
use std::ops::Bound;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::bucket::{self, fragment};
use super::overflow::{ROW, times};
use super::scan::Scanning;
use super::{HashTable, hash};
use crate::disk::pager::PageId;
use crate::engine::tree::{BLinkTree, Direction, Scan, scan_owned};
use crate::error::Result;

/// \[DESIGN\] The scan of a key's tree, boxed, as few keys have a tree,
/// so a look up of a key that has none, a UNIQUE check's most often, moves
/// and frees a small `Values` alone (RULES.md D2907).
type TreeScan = Box<Scan<Arc<BLinkTree>>>;

/// A key's values being read. It holds the table's shape, the next page of
/// the chain, the values read and not yet given, the trees the chain named,
/// and the tree being read with the value of it being given and the times
/// left to give it.
struct Values {
    held: Scanning,
    key: Vec<u8>,
    f: u32,
    at: Option<Result<PageId>>,
    pending: VecDeque<Vec<u8>>,
    trees: Vec<PageId>,
    tree: Option<TreeScan>,
    repeat: Option<(Vec<u8>, u64)>,
}

impl Values {
    /// Reads the next page of the chain into `pending`, the trees it names
    /// into `trees`. Returns none once the chain is read.
    #[inline]
    fn page(&mut self) -> Option<Result<()>> {
        let page = match self.at.take()? {
            Ok(page) => page,
            Err(e) => return Some(Err(e)),
        };
        let table = &self.held.0;
        let read = table
            .pool
            .read(table.file, page.0)
            .and_then(|content| Ok((bucket::next(&content)?, bucket::find(&content, &self.key, self.f)?)));
        Some(read.map(|(next, values)| {
            self.at = next.map(Ok);
            for value in values {
                match table.marked(&value) {
                    Some(meta) => self.trees.push(meta),
                    None => self.pending.push_back(value),
                }
            }
        }))
    }

    /// The next value of the trees, or none once they are read.
    fn of_trees(&mut self) -> Option<Result<Vec<u8>>> {
        loop {
            if let Some((value, left)) = self.repeat.as_mut() {
                if *left > 0 {
                    *left = left.saturating_sub(1);
                    return Some(Ok(value.clone()));
                }
                self.repeat = None;
            }
            if let Some(scan) = self.tree.as_mut() {
                match scan.next() {
                    Some(Ok((value, added))) => match times(&added) {
                        Ok(n) => self.repeat = Some((value, n)),
                        Err(e) => return Some(Err(e)),
                    },
                    Some(Err(e)) => return Some(Err(e)),
                    None => self.tree = None,
                }
                continue;
            }
            let meta = self.trees.pop()?;
            match self.held.0.tree(meta) {
                Ok(tree) => self.tree = Some(scan_owned(tree, Bound::Unbounded, Bound::Unbounded, Direction::Forward).into()),
                Err(e) => return Some(Err(e)),
            }
        }
    }
}

impl Iterator for Values {
    type Item = Result<Vec<u8>>;

    #[inline]
    fn next(&mut self) -> Option<Result<Vec<u8>>> {
        loop {
            if let Some(value) = self.pending.pop_front() {
                return Some(Ok(value));
            }
            match self.page() {
                Some(Ok(())) => {}
                Some(Err(e)) => return Some(Err(e)),
                None => return self.of_trees(),
            }
        }
    }
}

impl HashTable {
    /// The values of `key`, in the order added, those of its tree after in
    /// the order of their values. Each page of its bucket's chain is read
    /// as the values before it are taken, and its tree too. The table's
    /// shape does not change until what this gives is dropped.
    pub fn values(self: &Arc<Self>, key: &[u8]) -> impl Iterator<Item = Result<Vec<u8>>> + Send + 'static {
        let held = Arc::clone(self).held();
        let h = hash(key);
        let at = Some(held.0.head(held.0.current().bucket(h)));
        Values { held, key: key.to_vec(), f: fragment(h), at, pending: VecDeque::new(), trees: Vec::new(), tree: None, repeat: None }
    }

    /// The values of `key`, in the order added, those of its tree after.
    ///
    /// # Errors
    ///
    /// The buffer pool's errors, and SQLCODE -916 if a page is malformed.
    pub fn get(&self, key: &[u8]) -> Result<Vec<Vec<u8>>> {
        let h = hash(key);
        loop {
            let before = self.version.load(Ordering::Acquire);
            if before & 1 == 1 {
                std::thread::yield_now();
                continue;
            }
            let found = self.read_bucket(self.current().bucket(h), (key, fragment(h)), before);
            if self.version.load(Ordering::Acquire) != before {
                continue;
            }
            // A reader that locks nothing reads no tree, which a move may
            // free. It holds the shape and reads the key again.
            if found.as_ref().is_ok_and(|values| values.iter().any(|v| self.marked(v).is_some())) {
                let _held = self.holding();
                let again = self.read_bucket(self.current().bucket(h), (key, fragment(h)), self.version.load(Ordering::Acquire))?;
                return self.expanded_values(again);
            }
            return found;
        }
    }

    /// The values of `key` of fragment `f` in bucket `b`, read while the
    /// version is `before`. The read stops once the version changes, and
    /// the caller then reads again.
    fn read_bucket(&self, b: u64, (key, f): (&[u8], u32), before: u64) -> Result<Vec<Vec<u8>>> {
        let mut at = Some(self.head(b)?);
        let mut out = Vec::new();
        while let Some(p) = at {
            let page = self.pool.read(self.file, p.0)?;
            out.extend(bucket::find(&page, key, f)?);
            at = bucket::next(&page)?;
            if self.version.load(Ordering::Acquire) != before {
                break;
            }
        }
        Ok(out)
    }

    /// Whether `key` has an entry of `value`, and the entries of the key it
    /// compared with it. It reads the key's bucket, then seeks `value` in
    /// the key's tree if it has one, so the entries compared do not grow
    /// with the key's (RULES.md D2751). The shape is held meanwhile.
    ///
    /// # Errors
    ///
    /// As `get`.
    pub fn contains(&self, key: &[u8], value: &[u8]) -> Result<(bool, usize)> {
        if self.rows && value.len() != ROW {
            return Ok((false, 0));
        }
        let _held = self.holding();
        let h = hash(key);
        let (mut at, mut compared, mut tree) = (Some(self.head(self.current().bucket(h))?), 0_usize, None);
        while let Some(p) = at {
            let page = self.pool.read(self.file, p.0)?;
            let (values, n) = bucket::find_counted(&page, key, fragment(h))?;
            compared = compared.saturating_add(n);
            if values.iter().any(|v| v == value) {
                return Ok((true, compared));
            }
            tree = values.iter().find_map(|v| self.marked(v)).or(tree);
            at = bucket::next(&page)?;
        }
        let Some(meta) = tree else { return Ok((false, compared)) };
        Ok((self.tree(meta)?.get(value)?.is_some(), compared.saturating_add(1)))
    }
}

// Unit tests of the shape of a key's values (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D2907. A key's values hold its tree's
    /// scan boxed, so they are smaller than that scan, and a look up of a
    /// key with no tree moves none.
    #[test]
    fn a_keys_values_hold_its_trees_scan_boxed() {
        assert!(size_of::<Values>() < size_of::<Scan<Arc<BLinkTree>>>(), "{} bytes", size_of::<Values>());
    }
}
