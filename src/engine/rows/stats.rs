//! \[DESIGN\] The row store's statistics (RULES.md D31).
//!
//! A pass reads the newest committed version of every row, decoded whole.
//! A row's width is the bytes of its record in the leaf. The pass also
//! reads the frozen rows no entry of the tree stands for. A table of more
//! than twice `SAMPLED_ROWS` rows is sampled instead. Each run of
//! `CHUNK_IDS` row ids is read with a chance of `SAMPLED_ROWS` in its rows,
//! as a hash of the run with a fixed seed decides. A pass so reads about
//! `SAMPLED_ROWS` rows however large the table, and the same rows each
//! time. Its rows are then the count the table keeps (`rows/counted.rs`),
//! and the rest is scaled from the sample (`StatsBuilder::finish_sampled`).
//! Of its frozen rows only those of the runs sampled are read, and only
//! their groups' headers (`frozen/sampled.rs`).
//!
//! A table opened knows its count of rows as it opens (`rows/counted.rs`).
//! Its first statistics are those a checkpoint saved (`stats/saved.rs`,
//! RULES.md D1093). If none were saved, the plan that first asks gathers
//! them itself once recovery is done, and plans asking meanwhile wait for
//! that one pass (RULES.md D1092, D1158). While the maintenance runs on
//! threads of its own, a table made gathers its first so too, once rows
//! are committed to it, and so does a table whose changes since its last
//! pass outnumber that pass's rows. So no plan of a table turns on whether
//! the maintenance thread made such a pass first (RULES.md D3200, D3202).
//! Under a policy that runs the maintenance only as the program asks, the
//! first pass is that run's. If that pass fails, the database's
//! maintenance thread gathers them (`TableStorage::maintain`), and the
//! planner estimates without them meanwhile. Statistics whose pass found
//! no row tell nothing of the rows committed since, so a table holding
//! rows is planned as if it had none until its next pass (D3201).
//!
//! After that, the maintenance thread gathers them again once the table
//! has changed past the share of its rows and the number more that its
//! options STATISTICS.REFRESH_FRACTION and REFRESH_ROWS give
//! (`rows/options.rs`). A pass waits `PASS_SPACING` times as long as the
//! last one took (RULES.md D407), unless the changes outnumber the rows of
//! the last pass and REFRESH_ROWS more. A pass is made only if a plan read
//! the statistics since the last pass began (RULES.md D473). One thread
//! gathers at a time, and another finding them due meanwhile leaves them.
//!
//! A sampled pass tells the builder which run of row ids each row is of,
//! so a value seen in one run alone counts as seen once (RULES.md D381).
//! Each pass notes, of each column, whether its greatest value rose past
//! the last pass's, so a column growing with insertion is known. The
//! planner reads the statistics told how many rows were written since and
//! how many the table holds now (`stats/since.rs`).

mod image;
mod saved;

use std::ops::Bound;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use super::RowTable;
use super::frozen::Chosen;
use super::key;
use super::mvcc::Reader;
use super::options::{self, Refresh};
use super::row_id;
use crate::catalog::TableDesc;
use crate::engine::tree::Direction;
use crate::error::Result;
use crate::stats::parts::count;
use crate::stats::since::{Changed, GROWING};
use crate::stats::{Statistics, StatsBuilder, TableStats};
use crate::sync::{lock_builtin, read, write};
use crate::txn::{NO_TRANSACTION, TxId};
use crate::value::compare;
pub(super) use saved::Kept;

/// \[DESIGN\] About the rows a pass over a large table reads. It is three
/// times the values a column's sample keeps (`parts::SAMPLE_VALUES`), so
/// the sample is drawn from rows spread over the table, not from its first.
const SAMPLED_ROWS: u64 = 30_000;
/// \[DESIGN\] The row ids read together by a sampled pass. A run of them
/// lies in a leaf or two, so one descent of the tree reads it.
const CHUNK_IDS: u64 = 128;
/// The seed of the hash choosing the runs a sampled pass reads.
const SAMPLE_SEED: u64 = 0x2545_F491_4F6C_DD1D;
/// \[DESIGN\] How many times as long as a pass took the next waits after
/// it, at least. A table's passes then take at most a fiftieth of one
/// thread's time (RULES.md D407).
const PASS_SPACING: u32 = 50;
/// \[DESIGN\] What a plan waiting for an outgrown pass allows past the
/// pass's own time, for its thread to be run and to keep them. A
/// scheduler's slice is a few milliseconds.
const WAIT_FLOOR: Duration = Duration::from_millis(5);
/// How long a plan waiting for a pass sleeps between looks.
const WAIT_STEP: Duration = Duration::from_micros(50);

/// Whether a sampled pass of a table of `rows` rows reads the run of row
/// ids `chunk`. It does with a chance of `SAMPLED_ROWS` in `rows`, by a
/// hash of the run (XXH3-64 of its number, RULES.md D460), the same each
/// time.
fn sampled(chunk: u64, rows: u64) -> bool {
    let z = crate::hash::xxhash::Words::new(SAMPLE_SEED).hash(chunk);
    z.checked_rem(rows).is_none_or(|r| r < SAMPLED_ROWS)
}

/// A run of row ids a pass reads, by their keys, from and up to.
type Run = (Bound<Vec<u8>>, Bound<Vec<u8>>);

/// The runs of row ids a pass reads of the tree. That is every one, or of
/// a sampled pass those numbered `chunks`.
fn runs_of(chunks: Option<&[u64]>) -> Vec<Run> {
    let Some(chunks) = chunks else { return vec![(Bound::Unbounded, Bound::Unbounded)] };
    let run = |c: u64| (key(c.saturating_mul(CHUNK_IDS)).to_vec(), key(c.saturating_add(1).saturating_mul(CHUNK_IDS)).to_vec());
    chunks.iter().map(|&c| run(c)).map(|(low, high)| (Bound::Included(low), Bound::Excluded(high))).collect()
}

/// \[DESIGN\] A table's statistics, and how much it has changed since.
pub(super) struct Gathered {
    /// How they are sampled and refreshed, the store's and the table's own.
    base: Refresh,
    refresh: RwLock<Refresh>,
    stats: RwLock<Option<Arc<TableStats>>>,
    /// Rows inserted, updated or deleted by what has committed since the
    /// last pass, which saw them. They are not counted as they are written,
    /// as a pass cannot see an open transaction's and would take them as
    /// seen.
    changes: AtomicU64,
    /// The rows the last pass found.
    rows: AtomicU64,
    /// The passes that gathered them (RULES.md D991).
    passes: AtomicU64,
    /// Set while a thread gathers them.
    gathering: AtomicBool,
    /// Set for a table opened, whose statistics are due when first asked
    /// for.
    when_asked: AtomicBool,
    /// Set as a table opened is first asked for them, until gathered.
    asked: AtomicBool,
    /// Held by the plan making a table opened's first pass, and the plans
    /// asking meanwhile wait on it. It holds whether that pass was tried.
    first: Mutex<bool>,
    /// Set as a planning reads them, until a pass begins. The maintenance
    /// job gathers only statistics read since its last pass (RULES.md D473).
    read: AtomicBool,
    /// When it was made, which `earliest` counts from.
    made: Instant,
    /// The nanoseconds after `made` before which the next pass waits, of
    /// changes no more than the last pass's rows (`PASS_SPACING`).
    earliest: AtomicU64,
    /// The nanoseconds the last pass took, which bounds how long a plan
    /// waits for an outgrown pass running (`RowTable::wait_for_pass`).
    took: AtomicU64,
    /// Where they are saved with the table's pages (`stats/saved.rs`), of
    /// a table that has pages.
    kept: Option<Arc<Kept>>,
}

impl Gathered {
    /// None yet, to be kept as `refresh` says.
    pub(super) fn new(refresh: Refresh) -> Gathered {
        Gathered {
            base: refresh,
            refresh: RwLock::new(refresh),
            stats: RwLock::default(),
            changes: AtomicU64::default(),
            rows: AtomicU64::default(),
            passes: AtomicU64::default(),
            gathering: AtomicBool::default(),
            when_asked: AtomicBool::default(),
            asked: AtomicBool::default(),
            first: Mutex::default(),
            read: AtomicBool::default(),
            made: Instant::now(),
            earliest: AtomicU64::default(),
            took: AtomicU64::default(),
            kept: None,
        }
    }

    /// Itself, its statistics saved by `kept`.
    pub(super) fn kept_by(mut self, kept: Arc<Kept>) -> Gathered {
        self.kept = Some(kept);
        self
    }

    /// Makes its statistics saved as `sealing` seals.
    pub(super) fn seal_with(&self, sealing: &Arc<super::sealing::Sealing>) {
        if let Some(kept) = &self.kept {
            kept.seal_with(sealing);
        }
    }

    /// The page its statistics are saved in, 0 for none.
    pub(super) fn page(&self) -> u64 {
        self.kept.as_ref().map_or(0, |kept| kept.page())
    }

    /// Frees the page its statistics are saved in, of a table dropped.
    ///
    /// # Errors
    ///
    /// The buffer pool's.
    pub(super) fn free_page(&self) -> Result<()> {
        self.kept.as_ref().map_or(Ok(()), |kept| kept.free_page())
    }

    /// Takes the statistics page `page` holds, of a table opened that
    /// holds `live` rows, if it holds any. The rows it has more or fewer
    /// than they found are changes since their pass, so a table that
    /// changed much after its last pass gathers them again as it would
    /// have.
    pub(super) fn restore(&self, page: u64, live: u64) {
        let Some(stats) = self.kept.as_ref().and_then(|kept| kept.load(page)) else { return };
        let Ok(mut held) = write(&self.stats) else { return };
        self.rows.store(stats.rows, Ordering::Relaxed);
        self.changes.store(live.abs_diff(stats.rows), Ordering::Relaxed);
        *held = Some(Arc::new(stats));
    }

    /// Keeps `stats`, a pass's, as the table's, to be saved by the next
    /// checkpoint.
    fn keep(&self, stats: &Arc<TableStats>) -> Result<()> {
        *write(&self.stats)? = Some(Arc::clone(stats));
        if let Some(kept) = &self.kept {
            kept.wait(stats);
        }
        Ok(())
    }

    /// Keeps them as the options of `desc` say from now on.
    pub(super) fn reconfigure(&self, desc: &TableDesc) {
        if let Ok(mut refresh) = write(&self.refresh) {
            *refresh = options::refresh_of(desc, self.base);
        }
    }

    /// How they are sampled and refreshed now.
    fn refresh(&self) -> Refresh {
        read(&self.refresh).map_or(self.base, |r| *r)
    }

    /// Counts `rows` inserted, updated or deleted, committed.
    pub(super) fn changed(&self, rows: u64) {
        self.changes.fetch_add(rows, Ordering::Relaxed);
    }

    /// Whether a table opened was asked for them, or the table has changed
    /// enough to gather them again, past the share of its rows. A table
    /// whose last pass, if any, saw no row is due once a row is written, so
    /// a table of fewer rows than the refresh's own is gathered at all
    /// (RULES.md D1464).
    fn due(&self) -> bool {
        let Refresh { fraction, rows: more, .. } = self.refresh();
        let (seen, changes) = (self.rows.load(Ordering::Relaxed), self.changes.load(Ordering::Relaxed));
        let first = seen == 0 && changes > 0;
        self.asked.load(Ordering::Acquire) || first || count(changes) > count(seen) * fraction + count(more)
    }

    /// Whether a plan read them since the last pass began, or a table
    /// opened was asked for them. Only then does the maintenance job
    /// gather them.
    fn wanted(&self) -> bool {
        self.asked.load(Ordering::Acquire) || self.read.load(Ordering::Acquire)
    }

    /// Whether a pass due may be made now. It may if asked for, if the last
    /// pass is long enough past, or if the table changed past its rows and
    /// REFRESH_ROWS more.
    fn spaced(&self) -> bool {
        self.asked.load(Ordering::Acquire) || self.outgrown() || self.since_made() >= self.earliest.load(Ordering::Relaxed)
    }

    /// Whether the changes since the last pass outnumber the rows it found
    /// and REFRESH_ROWS more, so its statistics tell little of the table
    /// now. REFRESH_ROWS is read only past the rows, as every plan asks
    /// this (`made_due`).
    fn outgrown(&self) -> bool {
        let (seen, changes) = (self.rows.load(Ordering::Relaxed), self.changes.load(Ordering::Relaxed));
        changes > seen && count(changes) > count(seen) + count(self.refresh().rows)
    }

    /// The nanoseconds since it was made.
    fn since_made(&self) -> u64 {
        u64::try_from(self.made.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }

    /// Makes the next pass wait, after one that took `took`, `PASS_SPACING`
    /// times as long as it took.
    fn spaced_after(&self, took: Duration) {
        self.took.store(u64::try_from(took.as_nanos()).unwrap_or(u64::MAX), Ordering::Relaxed);
        let wait = u64::try_from(took.saturating_mul(PASS_SPACING).as_nanos()).unwrap_or(u64::MAX);
        self.earliest.store(self.since_made().saturating_add(wait), Ordering::Relaxed);
    }

    /// Makes them due when first asked for.
    pub(super) fn gather_when_asked(&self) {
        self.when_asked.store(true, Ordering::Relaxed);
    }

    /// The statistics of the last pass, if there was one. If none, and the
    /// table was opened, they are due from now on.
    pub(super) fn asked_for(&self) -> Option<Arc<TableStats>> {
        let stats = self.get();
        if stats.is_none() && self.when_asked.load(Ordering::Relaxed) {
            self.asked.store(true, Ordering::Release);
        }
        stats
    }

    /// The passes that gathered them.
    pub(super) fn passes(&self) -> u64 {
        self.passes.load(Ordering::Acquire)
    }

    /// The statistics of the last pass, if there was one.
    pub(super) fn get(&self) -> Option<Arc<TableStats>> {
        read(&self.stats).ok()?.clone()
    }

    /// The statistics of the last pass, as `asked_for` gives them, read
    /// after the rows written since, the table holding `live` rows.
    pub(super) fn answer(&self, live: u64) -> Option<Arc<dyn Statistics>> {
        // Written only as it changes, so plans reading them at once share
        // the line and do not take it from each other's cores.
        if !self.read.load(Ordering::Relaxed) {
            self.read.store(true, Ordering::Release);
        }
        let stats = self.asked_for()?;
        // A pass that found no row knows no value of the rows held now,
        // and would have every comparison keep none of them.
        if stats.rows == 0 && live > 0 {
            return None;
        }
        Some(Changed::of(stats, self.changes.load(Ordering::Relaxed), live))
    }

    /// Whether no pass has gathered them, and a table opened is to gather
    /// its first as asked. The plan that asks then makes the first pass
    /// (`RowTable::gather_first`). The lock of the statistics is not taken
    /// once a pass was made, as every plan asks this.
    fn first_due(&self) -> bool {
        self.passes.load(Ordering::Acquire) == 0 && self.when_asked.load(Ordering::Relaxed) && self.get().is_none()
    }

    /// Whether a plan asking while the maintenance runs on threads of its
    /// own makes a pass, rows having been committed since the last. It does
    /// if no pass was made (RULES.md D3200), or if the last is outgrown
    /// (D3202).
    fn made_due(&self) -> bool {
        if self.changes.load(Ordering::Relaxed) == 0 {
            return false;
        }
        if self.passes.load(Ordering::Acquire) == 0 && self.get().is_none() {
            return true;
        }
        self.outgrown()
    }
}

/// Notes in `stats` of each column at how many passes in a row its
/// greatest value rose past `previous`'s, the last pass's. A pass that
/// finds the same greatest value keeps the count, as one soon after
/// another, by maintenance and then by ANALYZE, says nothing of growth.
fn risen(stats: &mut TableStats, previous: Option<&TableStats>) {
    let Some(previous) = previous else { return };
    for (column, before) in stats.columns.iter_mut().zip(&previous.columns) {
        let order = column.max.as_ref().zip(before.max.as_ref()).and_then(|(now, then)| compare(now, then));
        column.rises = match order {
            Some(std::cmp::Ordering::Greater) => before.rises.saturating_add(1).min(GROWING),
            Some(std::cmp::Ordering::Equal) => before.rises,
            Some(std::cmp::Ordering::Less) | None => 0,
        };
    }
}

impl RowTable {
    /// Gathers the table's statistics in one pass, of every row or, of a
    /// large table, a sample of them (see the module's documentation), and
    /// keeps them.
    ///
    /// # Errors
    ///
    /// A row cannot be read, and the statistics are left as they were.
    pub(super) fn gather(&self) -> Result<Arc<TableStats>> {
        // Changes made during the pass may or may not be seen, so they
        // count towards the next.
        let begun = Instant::now();
        // Read during the pass, they are wanted by the next.
        self.gathered.read.store(false, Ordering::Release);
        let before = self.gathered.changes.load(Ordering::Relaxed);
        let rows = u64::try_from(self.counted.live.load(Ordering::Acquire)).unwrap_or(u64::MAX);
        let sampling = rows > SAMPLED_ROWS.saturating_mul(2);
        let (columns, how) = (self.format.columns(), self.gathered.refresh().sampling);
        let mut builder = if sampling { StatsBuilder::counting(columns, how) } else { StatsBuilder::sampling(columns, how) };
        // The runs of row ids a sampled pass reads, of the tree and of
        // the groups alike.
        let chunks = sampling.then(|| self.sampled_chunks(rows));
        // Its groups as they are before the tree is read, held to the end.
        let directory = self.groups()?;
        let runs = runs_of(chunks.as_deref());
        for (low, high) in &runs {
            for entry in self.tree.scan(low.as_ref().map(Vec::as_slice), high.as_ref().map(Vec::as_slice), Direction::Forward) {
                let (key, newest) = entry?;
                // Read again if an older version is released as it is read.
                let visible = self.unpinned((&key, newest), 0, &mut |bytes, _| self.visible_from(bytes.to_vec(), Reader::Latest))?;
                let Some(record) = visible.flatten() else { continue };
                let id = row_id(&key)?;
                let row = self.decode(id, &record, None)?;
                builder.at_run(id.checked_div(CHUNK_IDS).unwrap_or(0));
                builder.add(&row, record.len());
            }
        }
        // The frozen rows no entry stands for, each as wide as its record
        // would be (`rows/frozen.rs`).
        let mut record = Vec::new();
        // Only the rows sampled are decoded.
        let chosen = chunks.as_deref().map(|numbers| Chosen { runs: numbers, ids: CHUNK_IDS });
        self.each_unshadowed(&directory, chosen, |id, row| {
            record.clear();
            self.format.encode(&row, &mut record)?;
            builder.at_run(id.checked_div(CHUNK_IDS).unwrap_or(0));
            builder.add(&row, record.len());
            Ok(())
        })?;
        let mut stats = if sampling { builder.finish_sampled(rows) } else { builder.finish() };
        risen(&mut stats, self.gathered.get().as_deref());
        let stats = Arc::new(stats);
        self.gathered.keep(&stats)?;
        self.gathered.rows.store(stats.rows, Ordering::Relaxed);
        self.gathered.changes.fetch_sub(before, Ordering::Relaxed);
        self.gathered.asked.store(false, Ordering::Release);
        self.gathered.spaced_after(begun.elapsed());
        self.gathered.passes.fetch_add(1, Ordering::Release);
        Ok(stats)
    }

    /// The numbers of the runs of `CHUNK_IDS` row ids a pass sampling a
    /// table of `rows` rows reads, those `sampled` chooses, in order.
    fn sampled_chunks(&self, rows: u64) -> Vec<u64> {
        let ends = self.next.load(Ordering::Acquire).div_ceil(CHUNK_IDS);
        (0..ends).filter(|&chunk| sampled(chunk, rows)).collect()
    }

    /// Counts a row written by `tx`. It counts at once outside a
    /// transaction, whose writes are committed as they are made, and else
    /// at its commit (`commit_open`).
    pub(super) fn counted_change(&self, tx: TxId) {
        if tx == NO_TRANSACTION {
            self.gathered.changed(1);
        }
    }

    /// Whether its statistics are due to be gathered again, by the
    /// database's maintenance thread (`TableStorage::maintain`). They are
    /// if changed enough and read by a plan since the last pass (RULES.md
    /// D473).
    pub(super) fn gather_wanted(&self) -> bool {
        self.gathered.due() && self.gathered.wanted()
    }

    /// Gathers the first statistics of a table opened on the thread of the
    /// plan first asking for them, and, if `made`, those of a table made
    /// whose first are due or whose last pass is outgrown (`made_due`).
    /// Those asking for a first meanwhile wait until they are gathered
    /// (RULES.md D1092, D1158, D3200). A table opened's is tried once, and
    /// a failure leaves them due for the maintenance thread. A first pass
    /// of the maintenance thread holds the same lock (`gather_if_due`), so
    /// the asking plan waits for it too. Of statistics outgrown, a plan
    /// finding a pass running waits for it, bounded (`wait_for_pass`), and
    /// takes no lock another plan could wait on (D3202).
    fn gather_first(&self, made: bool) {
        let gathered = &self.gathered;
        if gathered.first_due() {
            let mut tried = lock_builtin(&gathered.first);
            if *tried || gathered.get().is_some() {
                return;
            }
            *tried = true;
            self.gather_unless_gathering();
        } else if made && gathered.made_due() {
            if gathered.get().is_none() {
                let _first = lock_builtin(&gathered.first);
                // A pass made while this waited may have made them current.
                if gathered.made_due() {
                    self.gather_unless_gathering();
                }
            } else if gathered.gathering.swap(true, Ordering::Acquire) {
                self.wait_for_pass();
            } else {
                let _ = self.gather();
                gathered.gathering.store(false, Ordering::Release);
            }
        }
    }

    /// Waits for the pass another thread is making of statistics outgrown,
    /// at most as long as it should take, so the plan reads the table as
    /// it is. That is the last pass's time scaled by the rows it reads now
    /// against the rows the last found, a sampled pass reading at most
    /// twice `SAMPLED_ROWS`, and `WAIT_FLOOR` more for the thread to be
    /// run. Past it the plan takes the statistics it has (RULES.md D3202).
    fn wait_for_pass(&self) {
        let gathered = &self.gathered;
        let seen = gathered.rows.load(Ordering::Relaxed).max(1);
        let live = u64::try_from(self.counted.live.load(Ordering::Acquire)).unwrap_or(u64::MAX);
        let reads = live.min(SAMPLED_ROWS.saturating_mul(2)).max(seen);
        let took = u128::from(gathered.took.load(Ordering::Relaxed));
        let expected = took.saturating_mul(u128::from(reads)).checked_div(u128::from(seen)).unwrap_or(0);
        let bound = Duration::from_nanos(u64::try_from(expected).unwrap_or(u64::MAX)).saturating_add(WAIT_FLOOR);
        let begun = Instant::now();
        while gathered.gathering.load(Ordering::Acquire) && begun.elapsed() < bound {
            std::thread::sleep(WAIT_STEP);
        }
    }

    /// Gathers them unless another thread is. A failure leaves them due
    /// (`asked_for`, `due`).
    fn gather_unless_gathering(&self) {
        let gathered = &self.gathered;
        if !gathered.gathering.swap(true, Ordering::Acquire) {
            let _ = self.gather();
            gathered.gathering.store(false, Ordering::Release);
        }
    }

    /// Its statistics, as a plan asks for them (`TableStorage::statistics`).
    /// A table opened's first are gathered by the asking, and, if `made`
    /// asks it (`TableStorage::statistics_first`), a table's whose first
    /// are due or whose last pass is outgrown.
    pub(super) fn statistics_asked(&self, made: bool) -> Option<Arc<dyn Statistics>> {
        self.gather_first(made);
        self.gathered.answer(u64::try_from(self.counted.live.load(Ordering::Acquire)).unwrap_or(u64::MAX))
    }

    /// Gathers them if due and asked to `now`, or wanted and spaced from
    /// the last pass, and no other thread is. Returns whether it did. A
    /// failure leaves them for the next call.
    pub(super) fn gather_if_due(&self, now: bool) -> bool {
        let gathered = &self.gathered;
        let due = gathered.due() && (now || (gathered.wanted() && gathered.spaced()));
        if !due {
            return false;
        }
        // A first pass, or any of a table opened, holds `first`, as the
        // asking plan's does, so a plan asking for its first statistics
        // meanwhile waits for them and is not planned without them. A plan
        // finding them outgrown waits for the pass, bounded, by `gathering`.
        let first = gathered.when_asked.load(Ordering::Relaxed) || gathered.get().is_none();
        let _first = first.then(|| lock_builtin(&gathered.first));
        if gathered.gathering.swap(true, Ordering::Acquire) {
            return false;
        }
        let _ = self.gather();
        gathered.gathering.store(false, Ordering::Release);
        true
    }
}

#[cfg(test)]
mod tests;
