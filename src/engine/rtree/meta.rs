//! \[DESIGN\] An R-link tree's meta page. It holds a tag, the format
//! version, the root page, the root's stamp, the next split stamp to give
//! and the meta page of the tree's overflow tree, if it has one
//! (`overflow.rs`, RULES.md D2752). A page that ends before the overflow
//! tree's field names none, as the format is changed in place.

use super::{RTree, corrupt};
use crate::bytes::{Put, Reader};
use crate::disk::pager::PageId;
use crate::error::Result;

/// The meta page's tag, 'R'.
pub(super) const META_TAG: u8 = 82;
/// The meta page's format.
pub(super) const META_VERSION: u8 = 1;
/// The overflow tree's field of a tree with none; the pager never
/// allocates this page number.
const NO_OVERFLOW: u64 = u64::MAX;

/// The meta page's fields.
#[derive(Clone, Copy)]
pub(super) struct Meta {
    pub(super) root: PageId,
    pub(super) stamp: u64,
    pub(super) next: u64,
    pub(super) overflow: Option<PageId>,
}

pub(super) fn meta_bytes(meta: Meta) -> Vec<u8> {
    let mut bytes = vec![META_TAG, META_VERSION];
    bytes.put_u64(meta.root.0);
    bytes.put_u64(meta.stamp);
    bytes.put_u64(meta.next);
    bytes.put_u64(meta.overflow.map_or(NO_OVERFLOW, |page| page.0));
    bytes
}

impl RTree {
    pub(super) fn meta_fields(&self) -> Result<Meta> {
        let page = self.inner.pool.read(self.inner.file, self.inner.meta.0)?;
        let mut r = Reader::new(&page, "R-tree metadata");
        let tag = r.u8()?;
        let version = r.u8()?;
        if tag != META_TAG || version != META_VERSION {
            return Err(r.corrupt("its tag or format version is unsupported"));
        }
        let (root, stamp, next) = (PageId(r.u64()?), r.u64()?, r.u64()?);
        let overflow = if r.at_end() { NO_OVERFLOW } else { r.u64()? };
        r.finish()?;
        Ok(Meta { root, stamp, next, overflow: (overflow != NO_OVERFLOW).then_some(PageId(overflow)) })
    }

    /// A split stamp no node of the tree has had, from the meta page's
    /// counter, so a page freed and allocated again repeats no stamp a
    /// scan remembers (RULES.md D139). Taken after the node's own lock.
    pub(super) fn fresh_stamp(&self) -> Result<u64> {
        let _meta = self.inner.locks.lock(self.inner.meta)?;
        let mut meta = self.meta_fields()?;
        let stamp = meta.next;
        meta.next = stamp.checked_add(1).ok_or_else(|| corrupt("its split stamps are exhausted"))?;
        *self.inner.pool.write(self.inner.file, self.inner.meta)? = meta_bytes(meta);
        Ok(stamp)
    }
}
