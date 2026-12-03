//! \[DESIGN\] (RULES.md D2753) Folding an HNSW index's change log into a
//! new image as a checkpoint begins, with writers going on. Opening an
//! index reads its image, then replays its log, an insert a record. A
//! database checkpoint captures the index's pages as they are, so a
//! database opened after a crash replays the log its last checkpoint
//! held. So each checkpoint folds a log whose replay would cost more than
//! writing the image anew.
//!
//! No node is appended while the graph is copied, as the copy holds the
//! vector hashes, and where the log ended is marked. The image is written
//! from the copy with no lock held, and writers append to the log meanwhile.
//! Then, the hashes held again, the records after the mark are copied to a
//! new log, and the meta page names the new image and log, written last.
//! The old pages are freed after. Until then the meta page names the old
//! image and log, which hold every change, so a crash at any step leaves
//! the index as the old pages hold it, and the new pages, which nothing
//! names, are lost space only. A save meanwhile, by maintenance or a
//! close, replaces the image and frees the log the mark is in, so the fold
//! is given up.

use super::chain::{Reader as ChainReader, Tail, Writer as ChainWriter, free_pages};
use super::{Hnsw, image, meta_bytes};
use crate::disk::pager::PageId;
use crate::error::Result;
use crate::sync::{lock, read};

/// \[DESIGN\] The nodes of an image whose writing costs as much as one
/// record's replay, which is an insert. Measured at the default M and
/// efConstruction in a release build, a record's replay cost as much as
/// writing 556, 790, 1,286 and 748 nodes of image at 4, 32, 128 and 768
/// dimensions. The least is rounded down, so a fold is never due before
/// a replay would cost more (RULES.md D2753).
pub(super) const REPLAY_NODES: u64 = 500;
/// \[DESIGN\] The nodes of an image whose writing costs as much as a save
/// apart from its nodes, its first pages and meta page. Measured as above,
/// a save of one node cost as much as writing 33 nodes at the fewest
/// dimensions, and fewer at more, rounded down (RULES.md D2753).
pub(super) const SAVE_NODES: u64 = 32;

/// An image written of a copy of the graph, which the meta page does not
/// name yet.
pub(super) struct Folded {
    /// The new image's first page.
    head: PageId,
    /// Every page of the new image.
    pages: Vec<PageId>,
    /// The image the copy was taken over.
    over: PageId,
    /// Where the log ended as the copy was taken.
    mark: (PageId, usize),
    /// The log's records then.
    records: u64,
}

impl Hnsw {
    /// Whether replaying its log at the next open would cost more than
    /// writing its image now.
    pub fn fold_due(&self) -> bool {
        let inner = &*self.inner;
        let records = lock(&inner.log).map_or(0, |log| log.1);
        let nodes = read(&inner.graph).map_or(0, |graph| u64::try_from(graph.len()).unwrap_or(u64::MAX));
        records.saturating_mul(REPLAY_NODES) > nodes.saturating_add(SAVE_NODES)
    }

    /// Folds its log into a new image if `fold_due`, writers going on.
    ///
    /// # Errors
    ///
    /// The buffer pool's, and a poisoned lock. The old image and log then
    /// stand.
    pub fn fold(&self) -> Result<()> {
        if !self.fold_due() {
            return Ok(());
        }
        match self.fold_written()? {
            Some(folded) => self.publish(folded),
            None => Ok(()),
        }
    }

    /// The image of a copy of the graph, written to new pages. Gives none
    /// if the budget refuses the copy, so the log stays to be replayed.
    pub(super) fn fold_written(&self) -> Result<Option<Folded>> {
        let inner = &*self.inner;
        let used = lock(&inner.memory)?.1;
        let Ok(reserved) = inner.budget.reserve(used, "an HNSW index's copy for its image") else { return Ok(None) };
        let (graph, codec) = self.codec_bytes()?;
        let (copy, over, mark, records) = {
            let hashes = graph.hashes();
            let log = lock(&inner.log)?;
            let over = *lock(&inner.image)?;
            let end = inner.pool.read(inner.file, log.0.last.0)?.len();
            (graph.copied_with(&hashes), over, (log.0.last, end), log.1)
        };
        drop(graph);
        let mut w = ChainWriter::new(&inner.pool, inner.file)?;
        if let Err(error) = image::write(&copy, &codec, &mut w) {
            // Unpublished pages, so a failed free leaks pages only.
            let _ = w.abandon();
            return Err(error);
        }
        drop((copy, reserved));
        let (head, pages) = w.finish()?;
        Ok(Some(Folded { head, pages, over, mark, records }))
    }

    /// Names `folded`'s image in the meta page, with a new log of the
    /// records appended since its copy, and frees the old pages.
    pub(super) fn publish(&self, folded: Folded) -> Result<()> {
        let inner = &*self.inner;
        let Folded { head, pages, over, mark, records } = folded;
        let graph = read(&inner.graph)?;
        let _appends = graph.hashes();
        let mut log = lock(&inner.log)?;
        let mut image_head = lock(&inner.image)?;
        if *image_head != over {
            return free_pages(&inner.pool, inner.file, &pages);
        }
        let named = self.named(over, log.0.head).and_then(|old| self.new_log(mark).map(|tail| (old, tail)));
        let (old, tail) = match named {
            Ok(both) => both,
            Err(error) => {
                // As above, as the meta page still names the old ones.
                let _ = free_pages(&inner.pool, inner.file, &pages);
                return Err(error);
            }
        };
        let quantizer = inner.quantizer.as_ref().map(|q| q.name());
        let bytes = meta_bytes(&self.config(), (inner.metric.name(), quantizer), (head, tail.head));
        if let Err(error) = inner.pool.write(inner.file, inner.meta).map(|mut page| *page = bytes) {
            // As above, the new log's pages with the image's.
            let _ = free_pages(&inner.pool, inner.file, &pages);
            let _ = ChainReader::new(&inner.pool, inner.file, tail.head).and_then(ChainReader::pages).and_then(|written| free_pages(&inner.pool, inner.file, &written));
            return Err(error);
        }
        *image_head = head;
        *log = (tail, log.1.saturating_sub(records));
        old.iter().try_for_each(|chain| free_pages(&inner.pool, inner.file, chain))
    }

    /// The pages of the image of first page `image` and of the log of first
    /// page `log`, which a publish frees.
    fn named(&self, image: PageId, log: PageId) -> Result<[Vec<PageId>; 2]> {
        let inner = &*self.inner;
        Ok([ChainReader::new(&inner.pool, inner.file, image)?.pages()?, ChainReader::new(&inner.pool, inner.file, log)?.pages()?])
    }

    /// A new log of the records of the log from `mark` to its end.
    fn new_log(&self, mark: (PageId, usize)) -> Result<Tail> {
        let inner = &*self.inner;
        let since = ChainReader::rest(&inner.pool, inner.file, mark)?;
        let mut tail = Tail::create(&inner.pool, inner.file)?;
        if since.is_empty() {
            return Ok(tail);
        }
        if let Err(error) = tail.append(&inner.pool, inner.file, &since) {
            // A failed append writes nothing, and its first page is named
            // by nothing, so a failed free leaks a page only.
            let _ = free_pages(&inner.pool, inner.file, &[tail.head]);
            return Err(error);
        }
        Ok(tail)
    }
}
