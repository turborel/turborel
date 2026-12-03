//! \[DESIGN\] (RULES.md D2753) Folding an HNSW index's change log into a
//! new image as a checkpoint begins, with writers going on. Opening an
//! index reads its image, then applies its log, a run of deltas a record
//! (RULES.md D1584). A database checkpoint captures the index's pages as
//! they are, so a database opened after a crash replays the log its last
//! checkpoint held. So each checkpoint folds a log whose replay would cost more than
//! writing the image anew.
//!
//! The fold marks where the log ends with the vector hashes held, so no
//! node is appended nor count changed meanwhile, its deltas made logged
//! first, and reads the sequence of the last of them, the node count, the
//! entry and each count then (`image::Frozen`, RULES.md D1584). That is all it holds
//! the hashes for, so writers wait only as long as reading a word a node
//! takes. The image is written after, as writers append to the log, of the
//! nodes counted at the mark, with their counts then, each list as some
//! writer left it, so the records after the mark replay over it as over an
//! image written at the mark. Then, the hashes held again, the records after
//! the mark are copied to a new log, and the meta page names the new image
//! and log, written last.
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

/// \[DESIGN\] The deltas of the log, a node or a list each, applied
/// without search (RULES.md D1584), whose replay costs as much as writing
/// a node of image. Measured at the default M and efConstruction in a
/// release build, a node of image cost as much as applying 0.32, 0.38,
/// 0.63 and 4.0 deltas at 4, 32, 128 and 768 dimensions on one run and
/// 0.42, 0.52, 0.86 and 4.9 on another. The most is rounded up, so a fold
/// is never due before a replay would cost more (RULES.md D2753).
pub(super) const NODE_DELTAS: u64 = 5;
/// \[DESIGN\] The nodes of an image whose writing costs as much as a save
/// apart from its nodes, its first pages and meta page. Measured as above,
/// a save's own pages cost as much as 5.7 nodes or more, rounded down
/// (RULES.md D2753).
pub(super) const SAVE_NODES: u64 = 5;

/// An image written of the graph as of a mark in its log, which the meta page does not
/// name yet.
pub(super) struct Folded {
    /// The new image's first page.
    head: PageId,
    /// Every page of the new image.
    pages: Vec<PageId>,
    /// The image the mark was taken over.
    over: PageId,
    /// Where the log ended, the mark.
    mark: (PageId, usize),
    /// The log's deltas at the mark.
    deltas: u64,
    /// The pages of the old image, and of the old log up to the mark's.
    old: Vec<PageId>,
}

impl Hnsw {
    /// Whether replaying its log at the next open would cost more than
    /// writing its image now.
    pub fn fold_due(&self) -> bool {
        let inner = &*self.inner;
        let deltas = lock(&inner.log).map_or(0, |log| log.1);
        let nodes = read(&inner.graph).map_or(0, |graph| u64::try_from(graph.len()).unwrap_or(u64::MAX));
        deltas > nodes.saturating_add(SAVE_NODES).saturating_mul(NODE_DELTAS)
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
        let folded = self.fold_written()?;
        self.publish(folded)
    }

    /// The image of the graph, written to new pages, its nodes, counts and
    /// entry as of the mark (`image::Frozen`).
    pub(super) fn fold_written(&self) -> Result<Folded> {
        let inner = &*self.inner;
        let (graph, codec) = self.codec_bytes()?;
        let (frozen, seq, over, (head, mark), deltas) = {
            let _appends = graph.hashes();
            let mut log = lock(&inner.log)?;
            // The deltas made are logged first, so the mark follows each of
            // them the sequence counts, and the records past it are those of
            // the deltas after (RULES.md D1584).
            let mut pending = inner.pending.hold();
            self.logged_held(&mut log, &mut pending)?;
            drop(pending);
            let seq = inner.seq.load(std::sync::atomic::Ordering::Acquire);
            let over = *lock(&inner.image)?;
            let end = inner.pool.read(inner.file, log.0.last.0)?.len();
            (image::Frozen::copied(&graph), seq, over, (log.0.head, (log.0.last, end)), log.1)
        };
        let mut w = ChainWriter::new(&inner.pool, inner.file)?;
        if let Err(error) = image::write(&graph, (&codec, seq), &frozen, &mut w) {
            // Unpublished pages, so a failed free leaks pages only.
            let _ = w.abandon();
            return Err(error);
        }
        drop(graph);
        let (image_head, pages) = w.finish()?;
        // The pages a publish frees, read now as writers go on, as only the
        // log past the mark changes. A save meanwhile may free them, so a
        // failed read then is no error, as the publish gives the fold up.
        match self.before(over, head, mark.0) {
            Ok(old) => Ok(Folded { head: image_head, pages, over, mark, deltas, old }),
            Err(_) if *lock(&inner.image)? != over => Ok(Folded { head: image_head, pages, over, mark, deltas, old: Vec::new() }),
            Err(error) => {
                // As above.
                let _ = free_pages(&inner.pool, inner.file, &pages);
                Err(error)
            }
        }
    }

    /// Names `folded`'s image in the meta page, with a new log of the
    /// records appended since its mark, and frees the old pages.
    pub(super) fn publish(&self, folded: Folded) -> Result<()> {
        let inner = &*self.inner;
        let Folded { head, pages, over, mark, deltas, mut old } = folded;
        let graph = read(&inner.graph)?;
        let appends = graph.hashes();
        let mut log = lock(&inner.log)?;
        let mut image_head = lock(&inner.image)?;
        if *image_head != over {
            return free_pages(&inner.pool, inner.file, &pages);
        }
        // The log's pages past the mark's, appended since.
        let past = ChainReader::new(&inner.pool, inner.file, mark.0).and_then(ChainReader::pages);
        let named = past.and_then(|since| self.new_log(mark).map(|tail| (since, tail)));
        let (since, tail) = match named {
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
            let _ = ChainReader::new(&inner.pool, inner.file, tail.head)
                .and_then(ChainReader::pages)
                .and_then(|written| free_pages(&inner.pool, inner.file, &written));
            return Err(error);
        }
        *image_head = head;
        *log = (tail, log.1.saturating_sub(deltas));
        // Named by nothing now, so freed with appends going on.
        drop((image_head, log, appends));
        drop(graph);
        old.extend(since.iter().skip(1));
        free_pages(&inner.pool, inner.file, &old)
    }

    /// The pages of the image of first page `image`, and of the log of
    /// first page `log` up to its page `last`, which a publish frees.
    fn before(&self, image: PageId, log: PageId, last: PageId) -> Result<Vec<PageId>> {
        let inner = &*self.inner;
        let mut old = ChainReader::new(&inner.pool, inner.file, image)?.pages()?;
        old.extend(ChainReader::new(&inner.pool, inner.file, log)?.pages_to(last)?);
        Ok(old)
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
