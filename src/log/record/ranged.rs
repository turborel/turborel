//! \[EXTENSION\] The records a range of a spanning database writes of
//! itself (RULES.md D4190, D3791). One holds the range's bounds as they
//! now are, written each time they change, outside any transaction and
//! synced. The other holds the catalog a range made new for a split took
//! of its source, as a checkpoint's image holds one (`db/snapshot.rs`).
//! Recovery and a replica following the log make each again.
//!
//! ```text
//! ranged (39): what u8 | 1: bounds (`span/bounds.rs`) | 2: the
//!              catalog, bytes
//! ```

use crate::bytes::{Put, Reader};
use crate::error::Result;
use crate::span::Bounds;

/// \[EXTENSION\] What a range wrote of itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ranged {
    /// Its bounds, from here on.
    Bounds(Bounds),
    /// The catalog it took of its source, as `Snapshot::put` wrote it.
    Adopted(Vec<u8>),
}

/// The mark of bounds.
const BOUNDS: u8 = 1;
/// The mark of a catalog taken.
const ADOPTED: u8 = 2;

/// Writes `ranged`'s body.
pub(super) fn put_ranged(out: &mut Vec<u8>, ranged: &Ranged) {
    match ranged {
        Ranged::Bounds(bounds) => {
            out.put_u8(BOUNDS);
            bounds.put(out);
        }
        Ranged::Adopted(catalog) => {
            out.put_u8(ADOPTED);
            out.put_bytes(catalog);
        }
    }
}

/// The body `put_ranged` wrote.
pub(super) fn ranged(r: &mut Reader<'_>) -> Result<Ranged> {
    match r.u8()? {
        BOUNDS => Ok(Ranged::Bounds(Bounds::get(r)?)),
        ADOPTED => Ok(Ranged::Adopted(r.bytes()?.to_vec())),
        other => Err(r.corrupt(&format!("no record of a range is marked {other}"))),
    }
}
