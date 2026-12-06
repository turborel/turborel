//! \[DESIGN\] A column store table's rows by batch (`TableStorage::scan_batches`,
//! RULES.md D31), in no particular order. First come its frozen rows, a
//! vector at a time, each column's values straight from its chunks, no row
//! made. Then come the tree's rows, as the reader sees them. The chunks the
//! scan's conditions cannot match are skipped. The rows of the rest, and
//! the tree's, are given for the filter to judge, as it judges every row
//! given. A vector of integers kept as runs says so (`Ints::with_runs`),
//! so the filter and the set functions work once a run.
//!
//! Of a frozen run, the conjuncts the scan can judge (`columns/judged.rs`,
//! RULES.md D360) are judged first, of their own columns alone. The other
//! columns are decoded only at the rows they keep (`batches/run.rs`). The
//! rows kept of a group's runs are gathered until they make half a batch,
//! so batches stay large. A column asked for late (RULES.md D361) is not
//! decoded at all, but given as the places of its rows in the group and
//! the group to decode them of (`frozen/late.rs`).
//!
//! As a group is taken up, the pages of the chunks its runs are read from
//! are asked to be read ahead, a window at a time (`columns/ahead.rs`).
//! Each chunk a run reads is opened once for the group's runs, and let go
//! as the runs pass it or the next group is taken up
//! (`columns/prepared.rs`).
//!
//! A group's rows the tree has entries for are read from them as the group
//! is taken up, the tree read once over its range of row ids, in whatever
//! order its rows are (COLUMNSTORE.ORDER). That range is then left out of
//! the tree's rows read last. A freeze meanwhile may take out an entry of
//! a row frozen before (`freeze.rs`), whose group's row is the same, so
//! each row is read once, of the one or the other.
//!
//! A morsel of a split cut where another member cut its own (RULES.md
//! D1508) is clipped to its row ids. A group that straddles them has its
//! row ids read as it is taken up, and only its rows of the morsel's ids
//! are given, as the rows the tree shadows are left out. Its tree's
//! entries outside them are left to the morsels they are of.
//!
//! \[DESIGN\] (RULES.md D3859) Of a group read whole, none of whose rows
//! the tree has an entry for, the runs that kept a row as the scan judged
//! its condition are kept in the store's conditions' cache
//! (`columns/conditions.rs`) once the group's runs are all read. A scan of
//! the same condition after reads only those runs of the group, and passes
//! over a group they are none of unread.

use std::collections::VecDeque;
use std::ops::Bound;
use std::sync::Arc;

use super::late::FrozenLate;
use super::merge::VECTOR_ROWS;
use super::tallies::GroupTally;
use super::{Directory, Entry};
use crate::engine::columns::ahead::GroupAhead;
use crate::engine::columns::conditions::{Asked, ConditionCache};
use crate::engine::columns::group::Group;
use crate::engine::columns::judged::Judgment;
use crate::engine::columns::prepared::Prepared;
use crate::engine::columns::scan::{both, read_ordered};
use crate::engine::rows::gathered::Gathering;
use crate::engine::rows::mvcc::Reader;
use crate::engine::rows::scan::Ranged;
use crate::engine::rows::{RowTable, key, row_id};
use crate::engine::tree::Direction;
use crate::error::Result;
use crate::storage::{BATCH_ROWS, Batch, Conjunction, LateSource, Ramp, RowId, Vetted};

mod measured;
mod pending;
mod run;
mod vetted;

pub(in crate::engine::rows) use vetted::Vetting;

/// \[DESIGN\] A column store table's batches.
pub(in crate::engine::rows) struct Batched {
    table: Arc<RowTable>,
    reader: Reader,
    columns: Vec<usize>,
    /// The condition, which skips chunks. The filter judges every row given.
    condition: Option<Conjunction>,
    /// The conjuncts of the condition judged of a run before its other
    /// columns are decoded (RULES.md D360).
    judgment: Judgment,
    /// The columns given late (RULES.md D361), and what the group being
    /// read decodes them of, if any is.
    late: Vec<usize>,
    source: Option<Arc<dyn LateSource>>,
    /// The columns given measured, that is late with their values' octet
    /// lengths (RULES.md D1267, `batches/measured.rs`).
    measured: Vec<usize>,
    /// The rows kept of the group being read, not yet given, and the
    /// columns judging decoded of them (RULES.md D366).
    pending: pending::Pending,
    /// Its groups, taken before its tree is read, held to the end.
    directory: Arc<Directory>,
    next_group: usize,
    /// The group being read, its row ids if the tree has entries for any,
    /// those it has entries for, in order, and its runs left to read.
    group: Option<(Arc<Group>, Vec<RowId>, Vec<RowId>)>,
    runs: VecDeque<(u32, u32)>,
    /// The records, unsealed, of the tree's entries in the group's range,
    /// left to give, each of its row.
    entries: Vec<(RowId, Vec<u8>)>,
    /// The tree's entries, of the zones the condition may match, once the
    /// groups are read.
    delta: Option<Ranged>,
    /// The ranges of row ids of the tree's entries read with the groups'
    /// rows, in order, left out of `delta`.
    read: Vec<(RowId, RowId)>,
    /// The pages of the group being read it asks to be read ahead.
    ahead: GroupAhead,
    /// The chunks of the group being read its runs have opened.
    prepared: Prepared,
    /// How many of the tree's rows each batch of them holds.
    ramp: Ramp,
    /// \[DESIGN\] (RULES.md D1266) What it judged of a batch of frozen
    /// rows as it made the batch (`run.rs`), until it is taken with that
    /// batch (`batches/vetted.rs`). Nothing is noted of a batch of the
    /// tree's rows, which it judges nothing of.
    vetted: Option<Vetted>,
    /// \[DESIGN\] (RULES.md D1508) The row ids it is clipped to, if any,
    /// and whether the group being read straddles them.
    clip: Option<(RowId, Option<RowId>)>,
    straddles: bool,
    /// \[EXTENSION\] The groups it took up and passed over (RULES.md D2682).
    tally: GroupTally,
    /// \[DESIGN\] (RULES.md D3859) Its condition as the conditions' cache
    /// names it, if the cache is on and keeps it.
    asked: Option<(Arc<ConditionCache>, Asked)>,
    /// The generation of the group being read whose runs that kept a row
    /// it notes for the cache, those runs so far, and the order its
    /// conjuncts are judged in.
    noting: Option<(u64, (Vec<(u32, u32)>, Vec<usize>))>,
}

impl Batched {
    /// The batches of `table`'s rows `reader` sees, of `columns`, only those
    /// `condition` matches if given. `directory` holds its groups.
    pub(in crate::engine::rows) fn new(
        table: Arc<RowTable>,
        (reader, directory): (Reader, Arc<Directory>),
        columns: Vec<usize>,
        condition: Option<Conjunction>,
    ) -> Batched {
        let judgment = Judgment::of(condition.as_ref(), table.format.types());
        let tally = GroupTally::of(&table.frozen.tallies);
        // What judging keeps is all the cache can be told.
        let cache = table.frozen.conditions.as_ref().filter(|c| c.is_on() && !judgment.is_empty());
        let asked = cache.and_then(|c| Some((Arc::clone(c), Asked::of(condition.as_ref()?)?)));
        Batched {
            table,
            reader,
            columns,
            condition,
            judgment,
            late: Vec::new(),
            source: None,
            measured: Vec::new(),
            pending: pending::Pending::default(),
            directory,
            next_group: 0,
            group: None,
            runs: VecDeque::new(),
            entries: Vec::new(),
            delta: None,
            read: Vec::new(),
            ahead: GroupAhead::default(),
            prepared: Prepared::default(),
            ramp: Ramp::default(),
            vetted: None,
            clip: None,
            straddles: false,
            tally,
            asked,
            noting: None,
        }
    }

    /// As `new`, of a morsel of a split scan alone (RULES.md D290, D354).
    /// Its `directory` holds only the groups within its row ids. Its tree's
    /// rows are those of `zones`, the ranges of the morsel's ids the
    /// condition may match, as the split judged its table's zones once for
    /// all its morsels (RULES.md D1052). Each batch of them is whole.
    pub(in crate::engine::rows) fn within(
        table: Arc<RowTable>,
        (reader, directory): (Reader, Arc<Directory>),
        (columns, condition): (Vec<usize>, Option<Conjunction>),
        zones: Vec<(RowId, Option<RowId>)>,
    ) -> Batched {
        let delta = Some(RowTable::ranged(&table, zones));
        Batched { delta, ramp: Ramp::whole(), ..Batched::new(table, (reader, directory), columns, condition) }
    }

    /// As it is, only its rows of ids in `range` given, from its first up
    /// to, not including, its end if it has one (RULES.md D1508). Its
    /// groups may straddle the range.
    pub(in crate::engine::rows) fn clipped(self, range: (RowId, Option<RowId>)) -> Batched {
        Batched { clip: Some(range), ..self }
    }

    /// As it is, with `late`, those of its columns asked for late, given so
    /// (RULES.md D361).
    pub(in crate::engine::rows) fn with_late(mut self, late: &[usize]) -> Batched {
        self.late = late.iter().copied().filter(|c| self.columns.contains(c)).collect();
        self
    }

    /// As it is, with the columns of `late` given late (`with_late`) and
    /// those of `measured` given measured (RULES.md D1267).
    pub(in crate::engine::rows) fn asked(self, (late, measured): (&[usize], &[usize])) -> Batched {
        let mut asked = self.with_late(late);
        asked.measured = measured.iter().copied().filter(|c| asked.columns.contains(c)).collect();
        asked.prepared.measure(&asked.measured);
        asked
    }

    /// Takes up the next group, its runs a vector at most each, and the
    /// tree's entries in its range. Gives whether there was one. A group the
    /// condition cannot match by its summary is passed over unread, and the
    /// tree's entries in its range are read with the rest.
    fn next_group(&mut self) -> Result<bool> {
        self.noted();
        let Some(entry) = self.directory.groups.get(self.next_group).cloned() else { return Ok(false) };
        self.group = None;
        self.prepared.clear();
        let matches = entry.summary.may_match(self.condition.as_ref());
        // The runs that kept a row as a scan before judged the condition, if
        // the cache holds them (RULES.md D3859).
        let cached = self.asked.as_ref().filter(|_| matches).and_then(|(cache, asked)| cache.kept(entry.generation, asked));
        let matches = matches && cached.as_ref().is_none_or(|kept| !kept.runs.is_empty());
        self.tally.group(matches);
        if !matches {
            self.next_group = self.next_group.saturating_add(1);
            return Ok(true);
        }
        self.straddles = self.clip.is_some_and(|(first, end)| entry.summary.first < first || end.is_some_and(|e| entry.summary.last >= e));
        let shadowed = self.entries_in(&entry)?;
        // Its header read for the columns read and those the condition
        // reads (RULES.md D1173).
        let mut wanted = self.condition.as_ref().map(Conjunction::columns).unwrap_or_default();
        wanted.extend_from_slice(&self.columns);
        let group = self.table.group_of(&entry, Some(&wanted))?;
        let pages = self.table.pages_for(&group)?;
        // Its row ids read only to tell the rows the tree shadows, or those
        // outside the ids it is clipped to.
        let ids = if shadowed.is_empty() && !self.straddles { Vec::new() } else { group.row_ids(&pages)? };
        let vector = u32::try_from(VECTOR_ROWS).unwrap_or(u32::MAX);
        // The runs kept before lie within those its summaries leave, so
        // they are not read again, and its conjuncts are judged in the
        // order they set.
        let (candidates, order) = if let Some(kept) = &cached {
            (both(&[(0, group.rows)], &kept.runs), kept.order.to_vec())
        } else {
            read_ordered(&group, &pages, self.condition.as_ref())?
        };
        self.judgment.order_by(&order);
        // Only what the group holds is noted, its runs judged as they are
        // read, so none the tree shadows or a morsel's clip leaves out.
        if cached.is_none() && shadowed.is_empty() && !self.straddles && self.asked.is_some() {
            self.noting = Some((entry.generation, (Vec::new(), order)));
        }
        // A late column's pages are read only as it is decoded. A measured
        // column's are read by the scan, which takes its lengths of them,
        // unless the group keeps its lengths apart (RULES.md D1319).
        let read =
            |c: &usize| !self.late.contains(c) && !self.measured.contains(c) || self.measured.contains(c) && group.lane(*c).is_none();
        let eager: Vec<usize> = self.columns.iter().copied().filter(read).collect();
        self.ahead.take_up(&group, &eager, &candidates);
        for (from, to) in candidates {
            let mut at = from;
            while at < to {
                let end = at.saturating_add(vector).min(to);
                self.runs.push_back((at, end));
                at = end;
            }
        }
        self.source = (!self.late.is_empty() || !self.measured.is_empty()).then(|| {
            let source: Arc<dyn LateSource> = Arc::new(FrozenLate::new(Arc::clone(&self.table), Arc::clone(&entry), Arc::clone(&group)));
            source
        });
        self.group = Some((group, ids, shadowed));
        self.next_group = self.next_group.saturating_add(1);
        Ok(true)
    }

    /// Tells the cache the runs noted of the group just read, its runs all
    /// read and judged (RULES.md D3859).
    fn noted(&mut self) {
        let (Some((generation, kept)), Some((cache, asked))) = (self.noting.take(), self.asked.as_ref()) else { return };
        cache.put(generation, asked, kept);
    }

    /// The record, unsealed, of the tree's entry of `id`, `newest`, as the
    /// reader sees it, if it sees the row. It is not judged here. The filter
    /// judges every row given over its vectors, and a record is decoded
    /// whole whatever is judged of it (`gathered.rs`), so judging it here
    /// would save no decoding, as judging a frozen run does (`run.rs`).
    fn delta_record(&self, (id, newest): (RowId, Vec<u8>)) -> Result<Option<Vec<u8>>> {
        let Some(record) = self.table.visible_from(newest, self.reader)? else { return Ok(None) };
        self.table.plain(id, &record).map(Some)
    }

    /// The ids of the tree's entries in `group`'s range of row ids, in
    /// order, the records of those the reader sees kept to give, and the
    /// range noted as read. The tree is read only over the ids whose
    /// shadow bits are set, not at all if none is (`shadow_bits.rs`).
    fn entries_in(&mut self, group: &Entry) -> Result<Vec<RowId>> {
        let mut shadowed = Vec::new();
        for (first, last) in self.table.shadow_ranges(group) {
            let (low, high) = (key(first), key(last));
            for entry in self.table.tree.scan(Bound::Included(&low[..]), Bound::Included(&high[..]), Direction::Forward) {
                let (k, newest) = entry?;
                let id = row_id(&k)?;
                shadowed.push(id);
                if !self.clip.is_none_or(|range| crate::engine::rows::split::inside(id, range)) {
                    continue;
                }
                if let Some(record) = self.delta_record((id, newest))? {
                    self.entries.push((id, record));
                }
            }
        }
        self.read.push((group.summary.first, group.summary.last));
        Ok(shadowed)
    }

    /// The positions from `from` to `to` of the group being read whose rows
    /// the tree has no entry for, of the ids it is clipped to if it is.
    /// None if it has an entry for none of the group's and the group lies
    /// within those ids, so every position is given and no list is made of
    /// them.
    fn unshadowed(&self, (from, to): (u32, u32)) -> Option<Vec<u32>> {
        let Some((_, ids, shadowed)) = &self.group else { return Some(Vec::new()) };
        if shadowed.is_empty() && !self.straddles {
            return None;
        }
        let clip = self.clip.filter(|_| self.straddles);
        let given =
            |id: RowId| shadowed.binary_search(&id).is_err() && clip.is_none_or(|range| crate::engine::rows::split::inside(id, range));
        let at = |p: u32| usize::try_from(p).ok().and_then(|p| ids.get(p)).copied();
        Some((from..to).filter(|&p| at(p).is_some_and(given)).collect())
    }

    /// A batch of the rows of the tree's entries left to give, if any, each
    /// column decoded straight into its vector (`gathered.rs`).
    fn entries_batch(&mut self) -> Result<Option<Batch>> {
        if self.entries.is_empty() {
            return Ok(None);
        }
        let rest = self.entries.split_off(self.entries.len().saturating_sub(BATCH_ROWS));
        let mut gathering = Gathering::new(self.table.format.types(), &self.columns);
        for (id, record) in &rest {
            self.table.gather_plain((*id, record), &mut gathering)?;
        }
        Ok(Some(gathering.take()))
    }

    /// Whether the tree's entry of `id` was read with the groups' rows.
    fn was_read(&self, id: RowId) -> bool {
        let after = self.read.partition_point(|&(first, _)| first <= id);
        after.checked_sub(1).and_then(|at| self.read.get(at)).is_some_and(|&(_, last)| id <= last)
    }

    /// The next batch of the tree's rows the reader sees, if any is left.
    fn delta_batch(&mut self) -> Result<Option<Batch>> {
        // Only the zones of the tree's rows the condition may match
        // (`rows/zones.rs`).
        let mut delta =
            self.delta.take().unwrap_or_else(|| RowTable::ranged(&self.table, self.table.zones.ranges(self.condition.as_ref())));
        let mut gathering = Gathering::new(self.table.format.types(), &self.columns);
        let mut failed = None;
        let rows = self.ramp.next_rows();
        while gathering.rows() < rows {
            let Some(entry) = delta.next() else { break };
            let found = entry.and_then(|(k, newest)| {
                let id = row_id(&k)?;
                let record = if self.was_read(id) { None } else { self.delta_record((id, newest))? };
                record.map(|plain| self.table.gather_plain((id, &plain), &mut gathering)).transpose()
            });
            if let Err(e) = found {
                failed = Some(e);
                break;
            }
        }
        self.delta = Some(delta);
        failed.map_or(Ok((gathering.rows() > 0).then(|| gathering.take())), Err)
    }

    fn step(&mut self) -> Result<Option<Batch>> {
        loop {
            if let Some(batch) = self.entries_batch()? {
                return Ok(Some(batch));
            }
            if let Some(run) = self.runs.pop_front() {
                if let Some((group, _, _)) = &self.group {
                    self.ahead.step(&self.table.pages_for(group)?);
                }
                match self.run_batch(run)? {
                    Some(batch) => return Ok(Some(batch)),
                    None => continue,
                }
            }
            // The rows kept of the group's last runs, before the next group.
            if let Some(batch) = self.kept_batch()? {
                return Ok(Some(batch));
            }
            if self.next_group()? {
                continue;
            }
            return self.delta_batch();
        }
    }
}

impl Iterator for Batched {
    type Item = Result<Batch>;

    fn next(&mut self) -> Option<Self::Item> {
        self.step().transpose()
    }
}
