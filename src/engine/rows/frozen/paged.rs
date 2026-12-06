//! \[DESIGN\] A table's directory of groups stored as a root over leaves
//! (RULES.md D3852). Each group published stored the whole directory again,
//! a summary of every group on a new chain of pages, and read the chain it
//! replaced back to free it. A load that publishes a group per batch so
//! wrote and read more the more groups it had made, its cost the square of
//! its groups.
//!
//! The summaries are instead kept on leaves, each a chain of pages holding
//! the summaries of a run of groups in row id order, under a root that
//! names each leaf and how many groups it holds. A publish writes again
//! only the leaves whose groups changed and the root, and frees the pages
//! of the leaves it replaced, which it holds in memory, so it reads
//! nothing. A leaf written whole, of as many groups as `leaf_groups` asks,
//! is kept by each publish after whose groups at its place are still its
//! own. The others, the last leaf as groups are added and a leaf one of
//! whose groups was replaced, are written again with their neighbours'
//! groups that are not on a kept leaf. So a load that adds a group at the
//! end writes its last leaf and the root, a copy on write of the changed
//! path, as the leaves of a log-structured merge tree are written once and
//! only its small upper level each time (O'Neil, Cheng, Gawlick and
//! O'Neil, "The Log-Structured Merge-Tree", Acta Informatica 1996).
//!
//! The new leaves and root are written to new pages, the meta page then
//! names the new root, and only then are the old root and replaced leaves
//! freed, so a crash at any point leaves the directory the meta page names
//! whole, as the one chain was before.
//!
//! ```text
//! root:  count u64, the high bit set if stamps follow;
//!        if so, stamps u64, then each (group u64, stamp u64) of a group
//!        made by a transaction open, its transaction with the high bit set;
//!        leaves u64, then each leaf's (first page u64, groups u64)
//! leaf:  each of its groups' summaries (`group/header.rs`)
//! ```

use std::sync::{Arc, Weak};

use super::{Directory, Entry, stamped};
use crate::disk::pager::PageId;
use crate::engine::columns::group::{self, Summary};
use crate::engine::rows::{RowTable, corrupt};
use crate::error::Result;
use crate::hash::xxhash::{Xxh3Map, Xxh3Set};
use crate::sync::lock_builtin;

/// The bytes the root takes for each leaf, its first page and its groups.
const ROOT_LEAF: usize = 16;

/// A leaf as stored, its groups held weakly, so a group no longer in the
/// directory is told apart from one made since in its memory.
#[derive(Clone)]
struct Leaf {
    groups: Vec<Weak<Entry>>,
    pages: Vec<PageId>,
    /// Whether it was written of as many groups as a leaf asks, so it is
    /// kept while its groups are.
    whole: bool,
    /// The bytes of its summaries.
    bytes: usize,
}

impl Leaf {
    /// Whether `groups` begin with its own groups.
    fn begins(&self, groups: &[Arc<Entry>]) -> bool {
        self.groups.len() <= groups.len() && self.groups.iter().zip(groups).all(|(w, e)| std::ptr::eq(w.as_ptr(), Arc::as_ptr(e)))
    }
}

/// The directory as last stored or read, its root's pages and its leaves.
#[derive(Default)]
pub(super) struct Stored {
    root: Vec<PageId>,
    leaves: Vec<Leaf>,
}

impl Stored {
    /// The mean bytes of a summary on its leaves, if any is.
    fn mean(&self) -> Option<usize> {
        let groups: usize = self.leaves.iter().map(|l| l.groups.len()).sum();
        let bytes: usize = self.leaves.iter().map(|l| l.bytes).sum();
        bytes.checked_div(groups)
    }

    /// Every page it takes, its root's and its leaves'.
    pub(super) fn pages(&self) -> Vec<PageId> {
        self.root.iter().chain(self.leaves.iter().flat_map(|l| &l.pages)).copied().collect()
    }
}

/// \[DESIGN\] (RULES.md D3852) The groups a leaf is written of, of a
/// directory of `groups` whose summaries take `mean` bytes each, on pages
/// that hold `capacity` bytes. A publish that adds a group writes its leaf,
/// some k summaries, and the root, `ROOT_LEAF` bytes for each of the
/// groups / k leaves. Their sum, k times mean plus `ROOT_LEAF` times groups
/// over k, is least at k the square root of `ROOT_LEAF` times groups over
/// mean. A leaf is never of fewer summaries than fill its first page.
fn leaf_groups(groups: usize, mean: usize, capacity: usize) -> usize {
    let mean = mean.max(1);
    let least = ROOT_LEAF.saturating_mul(groups).checked_div(mean).unwrap_or_default().isqrt();
    least.max(capacity.checked_div(mean).unwrap_or_default()).max(1)
}

/// The root of `directory` over `leaves`.
fn root_of(directory: &Directory, leaves: &[Leaf]) -> Result<Vec<u8>> {
    let count = u64::try_from(directory.groups.len()).ok().filter(|c| c & stamped::STAMPED == 0);
    let count = count.ok_or_else(|| corrupt("it has too many groups"))?;
    let open: Vec<(u64, u64)> =
        (0_u64..).zip(&directory.groups).map(|(n, e)| (n, e.stamp())).filter(|&(_, s)| s & stamped::OPEN != 0).collect();
    let mut bytes = Vec::with_capacity(16_usize.saturating_mul(open.len().saturating_add(leaves.len()).saturating_add(2)));
    if open.is_empty() {
        bytes.extend_from_slice(&count.to_le_bytes());
    } else {
        bytes.extend_from_slice(&(count | stamped::STAMPED).to_le_bytes());
        bytes.extend_from_slice(&u64::try_from(open.len()).unwrap_or(u64::MAX).to_le_bytes());
        for (n, stamp) in open {
            bytes.extend_from_slice(&n.to_le_bytes());
            bytes.extend_from_slice(&stamp.to_le_bytes());
        }
    }
    bytes.extend_from_slice(&u64::try_from(leaves.len()).unwrap_or(u64::MAX).to_le_bytes());
    for leaf in leaves {
        let first = leaf.pages.first().map_or(0, |p| p.0);
        bytes.extend_from_slice(&first.to_le_bytes());
        bytes.extend_from_slice(&u64::try_from(leaf.groups.len()).unwrap_or(u64::MAX).to_le_bytes());
    }
    Ok(bytes)
}

/// What a root holds, its groups' count, the stamp of each group, 0 for
/// one committed, and each leaf's first page and groups.
pub(super) struct Root {
    pub(super) count: usize,
    pub(super) stamps: Vec<u64>,
    leaves: Vec<(u64, usize)>,
}

/// The pages of a directory read, its root's, and each leaf's with its
/// groups and the bytes of their summaries.
pub(super) struct Layout {
    root: Vec<PageId>,
    leaves: Vec<(Vec<PageId>, usize, usize)>,
}

/// The words of `bytes`, each read as the root asks for it.
struct Words<'b>(&'b [u8]);

impl Words<'_> {
    fn next(&mut self, what: &str) -> Result<u64> {
        let (word, rest) = self.0.split_first_chunk::<8>().ok_or_else(|| corrupt(&format!("its groups' directory ends before {what}")))?;
        self.0 = rest;
        Ok(u64::from_le_bytes(*word))
    }

    fn count(&mut self, what: &str) -> Result<usize> {
        usize::try_from(self.next(what)?).map_err(|_| corrupt(&format!("its groups' directory has too many {what}")))
    }
}

/// The root stored as `bytes`.
pub(super) fn root(bytes: &[u8]) -> Result<Root> {
    let mut words = Words(bytes);
    let head = words.next("its count")?;
    let count = usize::try_from(head & !stamped::STAMPED).map_err(|_| corrupt("its groups' directory is too long"))?;
    let mut stamps = Vec::new();
    if head & stamped::STAMPED != 0 {
        stamps = vec![0; count];
        for _ in 0..words.count("stamps")? {
            let n = words.count("a stamp's group")?;
            let stamp = words.next("a stamp")?;
            *stamps.get_mut(n).ok_or_else(|| corrupt("a stamp names no group"))? = stamp;
        }
    }
    let leaves =
        (0..words.count("leaves")?).map(|_| Ok((words.next("a leaf")?, words.count("a leaf's groups")?))).collect::<Result<Vec<_>>>()?;
    if !words.0.is_empty() || leaves.iter().map(|l| l.1).sum::<usize>() != count {
        return Err(corrupt("its groups' directory is not whole"));
    }
    Ok(Root { count, stamps, leaves })
}

impl RowTable {
    /// Stores `directory`, and names it in the meta page, writing only the
    /// leaves whose groups changed since the directory last stored or read,
    /// and the root. It then frees the root and the leaves it replaced.
    pub(super) fn store_directory(&self, directory: &Directory) -> Result<()> {
        self.frozen.extents.name(directory.groups.iter().map(|e| &e.summary));
        let pages = self.group_pages()?;
        let types = self.format.types();
        let mut stored = lock_builtin(&self.frozen.paged);
        let mean = match stored.mean() {
            Some(mean) => mean,
            None => directory.groups.first().map(|e| summary_bytes(&e.summary, types)).transpose()?.unwrap_or(1),
        };
        let k = leaf_groups(directory.groups.len(), mean, pages.capacity);
        let mut made: Vec<Leaf> = Vec::new();
        let written = self.leaves_of(directory, (&stored, k), &mut made);
        let root = written.and_then(|leaves| {
            self.writing()?;
            Ok((group::write_chain(&pages, &root_of(directory, &leaves)?)?, leaves))
        });
        let (root, leaves) = match root {
            Ok(done) => done,
            Err(e) => {
                pages.free(&made.iter().flat_map(|l| l.pages.clone()).collect::<Vec<_>>());
                return Err(e);
            }
        };
        if let Err(e) = self.writing() {
            pages.free(&made.iter().flat_map(|l| l.pages.clone()).chain(root).collect::<Vec<_>>());
            return Err(e);
        }
        self.frozen.stored.store(root.first().map_or(0, |p| p.0), std::sync::atomic::Ordering::Release);
        self.write_meta()?;
        let kept: Xxh3Set<u64> = leaves.iter().flat_map(|l| &l.pages).map(|p| p.0).collect();
        let old = Stored { root: Vec::new(), leaves: std::mem::take(&mut stored.leaves) };
        let mut freed: Vec<PageId> = old.pages().into_iter().filter(|p| !kept.contains(&p.0)).collect();
        freed.append(&mut stored.root);
        pages.free(&freed);
        *stored = Stored { root, leaves };
        Ok(())
    }

    /// The leaves of `directory`, those of `stored` kept where their groups
    /// are still theirs, the others written of `k` groups each, each such
    /// leaf also put in `made`.
    fn leaves_of(&self, directory: &Directory, (stored, k): (&Stored, usize), made: &mut Vec<Leaf>) -> Result<Vec<Leaf>> {
        let starts: Xxh3Map<usize, &Leaf> =
            stored.leaves.iter().filter(|l| l.whole).filter_map(|l| Some((l.groups.first()?.as_ptr() as usize, l))).collect();
        let mut leaves = Vec::new();
        let mut run: Vec<&Arc<Entry>> = Vec::new();
        let mut at = 0;
        while let Some(rest) = directory.groups.get(at..).filter(|r| !r.is_empty()) {
            let kept = rest.first().and_then(|e| starts.get(&(Arc::as_ptr(e) as usize))).filter(|l| l.begins(rest));
            if let Some(&leaf) = kept {
                self.leaf_of(&mut run, k, (&mut leaves, made))?;
                leaves.push(leaf.clone());
                at = at.saturating_add(leaf.groups.len());
                continue;
            }
            run.extend(rest.first());
            at = at.saturating_add(1);
            if run.len() >= k {
                self.leaf_of(&mut run, k, (&mut leaves, made))?;
            }
        }
        self.leaf_of(&mut run, k, (&mut leaves, made))?;
        Ok(leaves)
    }

    /// Writes the groups of `run`, if any, as a leaf, whole if they are
    /// `k`, and empties it.
    fn leaf_of(&self, run: &mut Vec<&Arc<Entry>>, k: usize, (leaves, made): (&mut Vec<Leaf>, &mut Vec<Leaf>)) -> Result<()> {
        if run.is_empty() {
            return Ok(());
        }
        let mut bytes = Vec::new();
        for e in run.iter() {
            group::put_summary(&mut bytes, &e.summary, self.format.types())?;
        }
        self.writing()?;
        let pages = group::write_chain(&self.group_pages()?, &bytes)?;
        let leaf = Leaf { groups: run.iter().map(|e| Arc::downgrade(e)).collect(), pages, whole: run.len() >= k, bytes: bytes.len() };
        made.push(leaf.clone());
        leaves.push(leaf);
        run.clear();
        Ok(())
    }

    /// Reads the directory whose root's first page is `first`, its root and
    /// each leaf. Gives its root, its summaries in row id order, and its
    /// layout, which `held` keeps once the groups are made of them.
    pub(super) fn read_paged(&self, first: u64) -> Result<(Root, Vec<Summary>, Layout)> {
        let pages = self.group_pages()?;
        let (bytes, root_pages) = group::read_chain(&pages, PageId(first))?;
        let root = root(&bytes)?;
        let (mut summaries, mut leaves) = (Vec::with_capacity(root.count), Vec::with_capacity(root.leaves.len()));
        for &(page, groups) in &root.leaves {
            let (bytes, chain) = group::read_chain(&pages, PageId(page))?;
            let mut read = group::read_summaries(&bytes, self.format.types())?;
            if read.len() != groups {
                return Err(corrupt("a leaf of its groups' directory is not whole"));
            }
            summaries.append(&mut read);
            leaves.push((chain, groups, bytes.len()));
        }
        Ok((root, summaries, Layout { root: root_pages, leaves }))
    }

    /// Keeps `layout`, of the directory just read, its groups `entries`
    /// in row id order, so the next publish keeps its leaves. Each is
    /// taken as whole, as a publish keeps a leaf only where its groups are
    /// still its own.
    pub(super) fn held(&self, layout: Layout, entries: &[Arc<Entry>]) {
        let mut leaves = Vec::with_capacity(layout.leaves.len());
        let mut at = 0_usize;
        for (pages, n, bytes) in layout.leaves {
            let end = at.saturating_add(n);
            let groups = entries.get(at..end).unwrap_or_default().iter().map(Arc::downgrade).collect();
            leaves.push(Leaf { groups, pages, whole: true, bytes });
            at = end;
        }
        *lock_builtin(&self.frozen.paged) = Stored { root: layout.root, leaves };
    }

    /// Every page its stored directory takes, read first if it is not yet.
    ///
    /// # Errors
    ///
    /// As reading the directory.
    pub(in crate::engine::rows) fn directory_pages(&self) -> Result<Vec<PageId>> {
        self.groups()?;
        Ok(lock_builtin(&self.frozen.paged).pages())
    }
}

impl RowTable {
    /// Before each write of a publish, a leaf, the root and the meta page,
    /// does what a test asked, which may fail it there.
    #[cfg(test)]
    fn writing(&self) -> Result<()> {
        WRITING.with(|hook| hook.borrow_mut().as_mut().map_or(Ok(()), |h| h(self)))
    }

    #[cfg(not(test))]
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "R-TEST-1 deviation: the hook of the unit tests' failed writes, which does nothing outside them"
    )]
    fn writing(&self) -> Result<()> {
        Ok(())
    }
}

/// What a test does before each write of a publish on its thread.
#[cfg(test)]
type Writing = Box<dyn FnMut(&RowTable) -> Result<()>>;

#[cfg(test)]
thread_local! {
    static WRITING: std::cell::RefCell<Option<Writing>> = const { std::cell::RefCell::new(None) };
}

/// The bytes `summary` takes stored.
fn summary_bytes(summary: &Summary, types: &[crate::value::DataType]) -> Result<usize> {
    let mut bytes = Vec::new();
    group::put_summary(&mut bytes, summary, types)?;
    Ok(bytes.len())
}

#[cfg(test)]
mod tests;
