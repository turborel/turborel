//! \[DESIGN\] Freezing a table's rows into column groups (RULES.md D31), on
//! the database's maintenance thread (`TableStorage::maintain`), so no
//! transaction's end waits for it. A freeze is due when
//! COLUMNSTORE.FREEZE_ROWS rows past its last group are committed before
//! every snapshot, and COLUMNSTORE.FREEZE_DELAY seconds ago. Then a group of
//! up to COLUMNSTORE.GROUP_ROWS of them is written and published in a new
//! directory. Their entries are taken out of the tree once no reader holds a
//! directory from before it.
//!
//! Only a version stamped committed is frozen. Its entry is taken out only
//! if it is still the one frozen, so a row changed meanwhile keeps its
//! newer version in the tree, which readers take before the group's.

use std::cmp;
use std::collections::VecDeque;
use std::mem;
use std::ops::Bound;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::{Directory, Entry, Freeing, Retiring};
use crate::disk::pager::PageId;
use crate::engine::columns::group::Group;
use crate::engine::rows::options::{Columns, Places};
use crate::engine::rows::version::{Maker, Version};
use crate::engine::rows::zones::ZONE_ROWS;
use crate::engine::rows::{RowTable, key, row_id};
use crate::engine::tree::Direction;
use crate::error::Result;
use crate::storage::{Row, RowId};
use crate::sync::{lock_builtin, read, write};
use crate::txn::Timestamp;
use crate::value::{Value, sort_cmp};

/// \[DESIGN\] How long a freeze that found too few rows waits before it is
/// tried again at the same cutoff, a second. One past a cutoff moved on is
/// tried at once (RULES.md D1460).
const RETRY: Duration = Duration::from_secs(1);
/// \[DESIGN\] The most groups one call freezes, so a checkpoint, which
/// waits for it, is not held long.
const MOST_GROUPS: usize = 4;
/// Commits noted within each 64th of the delay are taken as the first.
const STEPS: u32 = 64;

/// Notes commit `at` in `commits`, for a delay of `delay` seconds. It notes
/// at most one in each 64th of the delay. A later commit is then taken as
/// the earlier one, which only delays its freeze.
pub(super) fn noted(commits: &mut VecDeque<(Timestamp, Instant)>, at: Timestamp, delay: u32) {
    let now = Instant::now();
    let step = Duration::from_secs(u64::from(delay)).checked_div(STEPS).unwrap_or_default();
    if commits.back().is_some_and(|&(_, when)| now.saturating_duration_since(when) < step) {
        return;
    }
    commits.push_back((at, now));
}

/// The latest commit noted at least `delay` seconds ago, 0 if none,
/// forgetting those before it.
fn delayed(commits: &mut VecDeque<(Timestamp, Instant)>, delay: u32) -> Timestamp {
    let Some(cut) = Instant::now().checked_sub(Duration::from_secs(u64::from(delay))) else { return 0 };
    while commits.get(1).is_some_and(|&(_, when)| when <= cut) {
        commits.pop_front();
    }
    commits.front().filter(|&&(_, when)| when <= cut).map_or(0, |&(at, _)| at)
}

/// The ids and rows of `rows`, each with its id, sorted by the columns of
/// `order`, ascending, as ORDER BY sorts them, their ids breaking ties.
pub(super) fn ordered<R: AsRef<[Value]>>(order: &Places, mut rows: Vec<(RowId, R)>) -> (Vec<RowId>, Vec<R>) {
    let order = order.places();
    if !order.is_empty() {
        rows.sort_by(|(a_id, a), (b_id, b)| {
            let (a, b) = (a.as_ref(), b.as_ref());
            let by = |&c: &usize| a.get(c).zip(b.get(c)).map_or(cmp::Ordering::Equal, |(x, y)| sort_cmp(x, y));
            order.iter().map(by).find(|o| o.is_ne()).unwrap_or_else(|| a_id.cmp(b_id))
        });
    }
    rows.into_iter().unzip()
}

/// A group just written, as an entry of the directory, with its pages.
pub(super) type Made = Option<(Arc<Entry>, Vec<PageId>)>;

/// A group just put in the directory, if one was, and the directory
/// before it.
pub(super) type Put = (Option<Arc<Entry>>, Arc<Directory>);

/// A freeze under way, noted from a row id on until it is dropped.
pub(super) struct Freezing<'f>(&'f AtomicU64);

impl<'f> Freezing<'f> {
    /// Notes in `from` a freeze under way of the rows from `first` on.
    pub(super) fn from(from: &'f AtomicU64, first: RowId) -> Freezing<'f> {
        from.store(first, Ordering::SeqCst);
        Freezing(from)
    }
}

impl Drop for Freezing<'_> {
    fn drop(&mut self) {
        self.0.store(super::NOT_FREEZING, Ordering::SeqCst);
    }
}

/// Whether a freeze that found too few rows as `tried` says, if one did,
/// is to be tried again at `cutoff`. So it is once its cutoff has moved
/// on, or a second has passed, as a row's stamp lands with no snapshot
/// moving.
fn retried(tried: Option<(Instant, Timestamp)>, cutoff: Timestamp) -> bool {
    tried.is_none_or(|(at, then)| cutoff != then || at.elapsed() >= RETRY)
}

impl RowTable {
    /// Whether a freeze, a rewrite or entries to take out may be due. A
    /// freeze is due if enough rows are past the last group, though a
    /// freeze found too few a moment ago, so the table stays noted for
    /// maintenance until they are frozen (`freeze_rows` waits, RULES.md
    /// D1460). A rewrite is due if enough frozen rows
    /// were given entries, or a group is stale against the options now
    /// (`rewrite::stale`). A run of small groups is due to be merged
    /// (`compact.rs`). Entries or pages are due to go if rows frozen
    /// have entries or values left.
    pub(in crate::engine::rows) fn freeze_wanted(&self) -> bool {
        let Ok(Some(columns)) = read(&self.frozen.columns).map(|c| *c) else { return false };
        let frozen = self.groups().map_or(0, |d| d.rows());
        let shadowed = usize::try_from(self.frozen.shadowed.load(Ordering::Acquire)).unwrap_or(usize::MAX);
        self.rows_due(&columns, frozen)
            || super::rewrite::due(shadowed, columns.group_rows, &columns)
            || self.groups().is_ok_and(|d| super::rewrite::stale(&d.groups, &columns))
            || self.compaction_wanted(&columns)
            || !lock_builtin(&self.frozen.retiring).is_empty()
            || !lock_builtin(&self.frozen.freeing).is_empty()
    }

    /// Freezes the rows due, if any, committed at or before `horizon`,
    /// writes again the groups due (`rewrite.rs`) and merges the runs of
    /// small groups due (`compact.rs`). It first takes out the entries of
    /// rows frozen before that no reader needs. Gives whether it froze,
    /// wrote or merged a group.
    pub(in crate::engine::rows) fn freeze_due(&self, horizon: Timestamp) -> Result<bool> {
        let Some(columns) = *read(&self.frozen.columns)? else { return Ok(false) };
        let Ok(_one) = self.frozen.freezing.try_lock() else { return Ok(false) };
        // Not while a checkpoint is captured (`TableFiles::freezes`).
        let _capturing = read(&self.freezes)?;
        self.retire_unread()?;
        let cutoff = match columns.freeze_delay {
            0 => horizon,
            delay => horizon.min(delayed(&mut lock_builtin(&self.frozen.commits), delay)),
        };
        let froze = self.freeze_rows(columns, cutoff)?;
        let rewrote = self.rewrite_due(columns, cutoff)?;
        Ok(self.compact_due(&columns, cutoff)? || rewrote || froze)
    }

    /// Freezes rows committed at or before `cutoff` past the last group, if
    /// as many as `columns` says are. Gives whether it froze any. One that
    /// found too few is not tried again at the same cutoff for a second, so
    /// a table whose rows wait for the horizon is not read at every turn.
    fn freeze_rows(&self, columns: Columns, cutoff: Timestamp) -> Result<bool> {
        if !self.rows_due(&columns, self.groups()?.rows()) || !retried(*lock_builtin(&self.frozen.tried), cutoff) {
            return Ok(false);
        }
        let fewest = usize::try_from(columns.due().min(u64::from(columns.group_rows))).unwrap_or(usize::MAX);
        let most = usize::try_from(columns.group_rows).unwrap_or(usize::MAX);
        // Noted before a row is read. A deletion committed after the row was
        // read, and collected before its group is published, keeps its
        // entry, so the row is not seen again (`mvcc/gc.rs`).
        let _noted = Freezing::from(&self.frozen.freezing_from, self.groups()?.last().map_or(0, |l| l.saturating_add(1)));
        let mut froze = false;
        for _ in 0..MOST_GROUPS {
            let entries = self.eligible(self.groups()?.last(), cutoff, most)?;
            if entries.len() < fewest {
                break;
            }
            self.freeze(entries, &columns)?;
            froze = true;
        }
        *lock_builtin(&self.frozen.tried) = (!froze).then(|| (Instant::now(), cutoff));
        Ok(froze)
    }

    /// Whether as many rows as `columns` says are past the `frozen` rows of
    /// its groups.
    fn rows_due(&self, columns: &Columns, frozen: u64) -> bool {
        let live = u64::try_from(self.counted.live.load(Ordering::Acquire)).unwrap_or(u64::MAX);
        live.saturating_sub(frozen) >= columns.due()
    }

    /// The entries of the tree after row `after`, up to `most` of them,
    /// whose newest version is a row stamped committed at or before
    /// `cutoff`.
    pub(super) fn eligible(&self, after: Option<RowId>, cutoff: Timestamp, most: usize) -> Result<Vec<(RowId, Vec<u8>)>> {
        let from = after.map(key);
        let lower = from.as_ref().map_or(Bound::Unbounded, |k| Bound::Excluded(&k[..]));
        let mut found = Vec::new();
        for entry in self.tree.scan(lower, Bound::Unbounded, Direction::Forward) {
            let (k, bytes) = entry?;
            let version = Version::parse(&bytes)?;
            if let (Maker::Committed(at), false) = (version.maker, version.deleted)
                && at <= cutoff
            {
                found.push((row_id(&k)?, bytes));
                if found.len() >= most {
                    break;
                }
            }
        }
        Ok(found)
    }

    /// Writes `entries`' rows as a group, sorted, and with Bloom filters,
    /// as `columns` says, and publishes it.
    fn freeze(&self, entries: Vec<(RowId, Vec<u8>)>, columns: &Columns) -> Result<()> {
        let group = self.written(&entries, columns)?;
        let rows = entries.len();
        self.publish((&[], Some(group)), entries)?;
        // [EXTENSION] Counted once the group is published (RULES.md D2682).
        self.frozen.tallies.froze(rows);
        Ok(())
    }

    /// `entries`' rows written as a group, sorted, and with Bloom filters,
    /// as `columns` says.
    pub(super) fn written(&self, entries: &[(RowId, Vec<u8>)], columns: &Columns) -> Result<Group> {
        let mut rows: Vec<(RowId, Row)> = Vec::with_capacity(entries.len());
        for (id, bytes) in entries {
            rows.push((*id, self.decode(*id, Version::parse(bytes)?.record, None)?));
        }
        let (ids, rows) = ordered(&columns.order, rows);
        let (order, bloom, sketch) = (columns.order.places(), columns.bloom.places(), columns.sketch.places());
        Group::write(&self.group_pages()?, self.format.types(), (&ids, &rows), (&order, &bloom, &sketch))
    }

    /// Puts `group`, if any, in the directory in the place of the groups
    /// `old`, and stores the directory. The tree's `entries` of its rows
    /// are to be taken out, and the pages of `old` freed once no reader
    /// holds them.
    pub(super) fn publish(&self, (old, group): (&[Arc<Entry>], Option<Group>), entries: Vec<(RowId, Vec<u8>)>) -> Result<()> {
        let made = group.map(|g| self.made(g)).transpose()?;
        self.publish_entry((old, made), entries)
    }

    /// `group`, just written, as an entry of the directory, with its pages.
    pub(super) fn made(&self, group: Group) -> Result<(Arc<Entry>, Vec<PageId>)> {
        let pages = group.pages()?;
        Ok((self.entry_of(group)?, pages))
    }

    /// As `publish`, of the entry `made` of a group just written, if any,
    /// with its pages. It is put in the directory, then its shadow bits
    /// are marked.
    pub(super) fn publish_entry(&self, (old, made): (&[Arc<Entry>], Made), entries: Vec<(RowId, Vec<u8>)>) -> Result<()> {
        let put = self.put((old, made))?;
        self.marked(put, entries)
    }

    /// Puts `made`, if any, in the directory in the place of the groups
    /// `old`, and stores the directory. A reader may take the group from then on,
    /// before its shadow bits are marked. They are not settled yet, so it
    /// reads the tree over the group's range whole, and misses no entry
    /// the mark has yet to find (`shadow_bits.rs`, RULES.md D1100).
    ///
    /// \[DESIGN\] (RULES.md D3853) One publish at a time stores the next
    /// directory, made of the one that stands, under a lock of its own, and
    /// only the swap of the two takes the directory's lock. So no reader,
    /// and no load encoding its next group, waits while the directory is
    /// written.
    pub(super) fn put(&self, (old, made): (&[Arc<Entry>], Made)) -> Result<Put> {
        // Read first, if it is not yet, so the groups put go with the rest.
        self.groups()?;
        let old_pages = old.iter().map(|o| self.group_of(o, None).and_then(|g| g.pages())).collect::<Result<Vec<_>>>()?;
        let (made, made_pages) = made.unzip();
        let _one = lock_builtin(&self.frozen.publishing);
        let standing = self.frozen.current()?;
        let mut groups: Vec<Arc<Entry>> = standing.groups.iter().filter(|e| !old.iter().any(|o| Arc::ptr_eq(e, o))).cloned().collect();
        drop(standing);
        groups.extend(made.iter().cloned());
        groups.sort_by_key(|e| e.summary.first);
        let next = Arc::new(Directory::of(groups));
        if let Err(e) = self.store_directory(&next) {
            // Freed as it goes, because it was never published.
            if let (Some(m), Some(pages)) = (&made, made_pages) {
                m.retire(pages);
            }
            return Err(e);
        }
        for (o, pages) in old.iter().zip(old_pages) {
            o.retire(pages);
        }
        let end = next.groups.last().map_or(0, |e| e.summary.last.saturating_add(1));
        let before = mem::replace(&mut *write(&self.frozen.directory)?, next);
        self.frozen.end_groups(end);
        Ok((made, before))
    }

    /// Marks the shadow bits of the group `put` in the directory, if one
    /// was, and settles them. The tree's `entries` of its rows are then
    /// taken out once no reader holds the directory before it.
    pub(super) fn marked(&self, (made, before): Put, entries: Vec<(RowId, Vec<u8>)>) -> Result<()> {
        // After it is in the directory, so a writer that did not find it
        // wrote its entry before this reads the tree (`shadow_bits.rs`).
        if let Some(m) = &made {
            self.mark_published(m, &entries)?;
        }
        lock_builtin(&self.frozen.retiring).push(Retiring { before: Arc::downgrade(&before), entries });
        drop(before);
        self.retire_unread()
    }

    /// Takes out the tree's entries of rows frozen, in the order frozen,
    /// once no reader holds a directory from before their group. Each goes
    /// only if it is still the version frozen.
    pub(in crate::engine::rows) fn retire_unread(&self) -> Result<()> {
        let ready = {
            let mut retiring = lock_builtin(&self.frozen.retiring);
            let unread = retiring.iter().take_while(|r| r.before.strong_count() == 0).count();
            retiring.drain(..unread).collect::<Vec<_>>()
        };
        let mut pages = Vec::new();
        for retired in ready {
            let mut zone = None;
            for (id, bytes) in retired.entries {
                if self.tree.delete_if(&key(id), &bytes)? {
                    pages.extend(self.values_out_of_line(id, Version::parse(&bytes)?.record));
                }
                // Its zone may be wider than the tree's rows from here on,
                // so it is summed up again (`rows/zones.rs`).
                let at = id.checked_div(ZONE_ROWS);
                if zone != at {
                    self.zones.undone(id);
                    zone = at;
                }
            }
        }
        self.free_unread(pages)
    }

    /// \[DESIGN\] Frees `pages`, the values out of line of entries just
    /// taken out, once no reader holds the directory that stands now. It
    /// also frees the pages so held before whose readers are done, in the
    /// order held (RULES.md D1140). A read that may have found such an entry
    /// holds that directory, or one before it, from before it read the tree
    /// until it has fetched the entry's values. A scan takes it as it is
    /// made, and a read by row id as it begins (`Frozen::pinned`). The
    /// directory is put again as another of the same groups, so reads after
    /// it, which cannot find the entries, hold up no free.
    fn free_unread(&self, pages: Vec<PageId>) -> Result<()> {
        if !pages.is_empty() {
            let mut held = write(&self.frozen.directory)?;
            let again = Arc::new(held.again());
            let stood = mem::replace(&mut *held, again);
            lock_builtin(&self.frozen.freeing).push(Freeing { after: Arc::downgrade(&stood), pages });
        }
        let ready = {
            let mut freeing = lock_builtin(&self.frozen.freeing);
            let unread = freeing.iter().take_while(|f| f.after.strong_count() == 0).count();
            freeing.drain(..unread).collect::<Vec<_>>()
        };
        for freed in ready {
            self.free(&freed.pages);
        }
        Ok(())
    }
}
