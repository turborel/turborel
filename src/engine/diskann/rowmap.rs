//! \[DESIGN\] The row map. It tells which node holds a (vector, row id)
//! entry, for `rows`, for `remove` and for an insert of an entry already
//! held. It is a B-link tree in the same file (`engine/tree.rs`). Its key
//! is an 8-byte hash of the stored vector and then the row id, both
//! big-endian, so a vector's rows are one range. The vector itself would
//! pass a B-link tree's key limit. Its value is the node number. The
//! node's stored vector is compared, so a hash shared by two vectors of
//! one row only moves the later to the next hash, at most `PROBES` of them.
//! Consolidation takes a freed node's entry out and can leave an empty
//! probe before a held one. So a lookup tries every probe and never stops
//! at the first empty one.

use std::ops::Bound;

use crate::engine::tree::Direction;
use crate::error::{Code, Result, SqlError};
use crate::hash::xxhash::xxh3_64;

use super::DiskAnn;
use super::node::{corrupt, u32_at};

/// \[DESIGN\] (RULES.md D3933) Hashes tried for one row's vectors before a
/// collision is refused. Two vectors of one row share an XXH3 hash with
/// odds of one in 2^64, so the second probe is taken about never, and a
/// refusal needs two such collisions in one row. Each probe is a look up
/// of the row map that every insert of a new entry makes, as a lookup
/// never stops at an empty probe, so a probe more costs every insert one
/// tree search for odds below one in 2^128.
pub(super) const PROBES: u64 = 2;
/// Bytes of a key, the hash and then the row id.
const KEY: usize = 16;
/// The bytes of the hash in a key.
const HASH: usize = 8;

/// A range of row map keys.
type Range<'a> = (Bound<&'a [u8]>, Bound<&'a [u8]>);

/// Where an entry is, or where it would go.
pub(super) enum Found {
    /// The node holding it.
    Node(u32),
    /// Not held. This is the key a new node's entry takes.
    Absent([u8; KEY]),
}

/// The key of `hash` and `row`.
pub(super) fn key(hash: u64, row: u64) -> [u8; KEY] {
    let mut k = [0_u8; KEY];
    let (h, r) = k.split_at_mut(HASH);
    h.copy_from_slice(&hash.to_be_bytes());
    r.copy_from_slice(&row.to_be_bytes());
    k
}

/// The row id of a key.
fn row_of(k: &[u8]) -> u64 {
    let mut b = [0_u8; HASH];
    b.iter_mut().zip(k.iter().skip(HASH)).for_each(|(d, s)| *d = *s);
    u64::from_be_bytes(b)
}

/// The hash of stored vector bytes.
pub(super) fn hash_of(stored: &[u8]) -> u64 {
    xxh3_64(stored)
}

impl DiskAnn {
    /// The node holding (`stored`, `row`), or the first empty key, which a
    /// new node's entry takes.
    ///
    /// # Errors
    ///
    /// SQLCODE -900 if `PROBES` vectors of one row share a hash, and the
    /// buffer pool's.
    pub(super) fn find(&self, stored: &[u8], row: u64) -> Result<Found> {
        let first = hash_of(stored);
        let mut empty = None;
        for probe in 0..PROBES {
            let k = key(first.wrapping_add(probe), row);
            let Some(value) = self.inner.rowmap.get(&k)? else {
                empty = empty.or(Some(k));
                continue;
            };
            let node = u32_at(&value, 0);
            if self.holds(node, stored)? {
                return Ok(Found::Node(node));
            }
        }
        empty
            .map(Found::Absent)
            .ok_or_else(|| SqlError::new(Code::Unsupported, "[EXTENSION] too many vectors of one row share a DiskANN hash"))
    }

    /// The node holding (`stored`, `row`), if any, by a look up of each
    /// probe's key, whatever other rows hold the vector (RULES.md D2753).
    ///
    /// # Errors
    ///
    /// The buffer pool's.
    pub(super) fn node_of(&self, stored: &[u8], row: u64) -> Result<Option<u32>> {
        let first = hash_of(stored);
        for probe in 0..PROBES {
            crate::index::visited(1);
            let Some(value) = self.inner.rowmap.get(&key(first.wrapping_add(probe), row))? else { continue };
            let node = u32_at(&value, 0);
            if self.holds(node, stored)? {
                return Ok(Some(node));
            }
        }
        Ok(None)
    }

    /// Whether node `node` stores `stored`.
    fn holds(&self, node: u32, stored: &[u8]) -> Result<bool> {
        let record = self.record(node)?;
        Ok(self.inner.shape.stored_vector(&record)? == stored)
    }

    /// Every (row, node) whose node stores `stored`.
    ///
    /// # Errors
    ///
    /// The buffer pool's.
    pub(super) fn entries_of(&self, stored: &[u8]) -> Result<Vec<(u64, u32)>> {
        let first = hash_of(stored);
        let (low, high) = (key(first, 0), key(first.wrapping_add(PROBES), 0));
        let mut found = Vec::new();
        let ranges: Vec<Range<'_>> = if high > low {
            vec![(Bound::Included(&low[..]), Bound::Excluded(&high[..]))]
        } else {
            vec![(Bound::Included(&low[..]), Bound::Unbounded), (Bound::Unbounded, Bound::Excluded(&high[..]))]
        };
        for (from, to) in ranges {
            for entry in self.inner.rowmap.scan(from, to, Direction::Forward) {
                let (k, value) = entry?;
                crate::index::visited(1);
                let node = u32_at(&value, 0);
                if self.holds(node, stored)? {
                    found.push((row_of(&k), node));
                }
            }
        }
        Ok(found)
    }

    /// Records node `node` under key `k`. Gives whether the key was absent.
    pub(super) fn map(&self, k: &[u8; KEY], node: u32) -> Result<bool> {
        // The queue is held across the change, so a key's deltas come in
        // the order it changed (RULES.md D1584).
        let mut deltas = self.pushes().then(|| self.inner.deltas.hold());
        let put = self.inner.rowmap.insert(k, &node.to_le_bytes())?;
        if let Some(deltas) = deltas.as_mut().filter(|_| put) {
            deltas.push(&super::linked::keyed(k, node, true));
        }
        Ok(put)
    }

    /// Takes key `k` out if it still names node `node`.
    pub(super) fn unmap(&self, k: &[u8; KEY], node: u32) -> Result<bool> {
        let mut deltas = self.pushes().then(|| self.inner.deltas.hold());
        let taken = self.inner.rowmap.delete_if(k, &node.to_le_bytes())?;
        if let Some(deltas) = deltas.as_mut().filter(|_| taken) {
            deltas.push(&super::linked::keyed(k, node, false));
        }
        Ok(taken)
    }

    /// The row map key of node `node` holding `stored` for `row`, by
    /// probing as `find` does. None if a probe is empty and none names it.
    pub(super) fn key_of(&self, stored: &[u8], row: u64, node: u32) -> Result<Option<[u8; KEY]>> {
        let first = hash_of(stored);
        let mut full = true;
        for probe in 0..PROBES {
            let k = key(first.wrapping_add(probe), row);
            let Some(value) = self.inner.rowmap.get(&k)? else {
                full = false;
                continue;
            };
            if u32_at(&value, 0) == node {
                return Ok(Some(k));
            }
        }
        if full { Err(corrupt("a node's row map entry is past its probes")) } else { Ok(None) }
    }
}
