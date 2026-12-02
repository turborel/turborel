//! \[DESIGN\] A scan of a table with frozen row groups (RULES.md D31). Its
//! tree's entries and its groups' rows are merged in row id order, and a
//! row's entry is taken before its frozen values. Each group's rows are
//! read a vector at a time, only of the runs whose chunks a condition may
//! match (`columns/scan.rs`), with their chunks' pages read ahead
//! (`columns/ahead.rs`). The rows of a group sorted by its columns
//! (COLUMNSTORE.ORDER) are all read as it is taken up, then put in row id
//! order.

use std::collections::VecDeque;
use std::iter::Peekable;
use std::sync::Arc;

use super::Directory;
use super::tallies::GroupTally;
use crate::engine::columns::ahead::GroupAhead;
use crate::engine::columns::group::Group;
use crate::engine::columns::scan::{read_candidates, rows};
use crate::engine::rows::mvcc::Reader;
use crate::engine::rows::scan::TreeOf;
use crate::engine::rows::{RowTable, row_id};
use crate::engine::tree::Scan;
use crate::error::Result;
use crate::storage::{Conjunction, Row, RowId};

/// \[DESIGN\] The rows a scan reads of a group at a time, a vector.
pub(super) const VECTOR_ROWS: usize = 2048;

/// What a merged scan gives, the rows a reader sees or only the frozen
/// rows no entry of the tree stands for.
#[derive(Debug, Clone, Copy)]
pub(in crate::engine::rows) enum Merging {
    /// Every row `Reader` sees.
    Seen(Reader),
    /// Only the frozen rows the tree has no entry for.
    FrozenOnly,
}

/// What a step of a merged scan found.
enum Step {
    /// The end of the scan.
    End,
    /// A row it gives.
    Row((RowId, Row)),
    /// An entry of the tree it does not give.
    Skip,
}

/// \[DESIGN\] A table's rows, its tree's and its groups', in row id order.
pub(in crate::engine::rows) struct Merged {
    table: Arc<RowTable>,
    merging: Merging,
    columns: Vec<usize>,
    condition: Option<Conjunction>,
    delta: Peekable<Scan<TreeOf>>,
    directory: Arc<Directory>,
    /// The next group to read.
    next_group: usize,
    /// The group being read, its row ids, and the runs of it left.
    group: Option<(Arc<Group>, Vec<RowId>)>,
    runs: VecDeque<(u32, u32)>,
    frozen: VecDeque<(RowId, Row)>,
    /// The pages of the group being read it asks to be read ahead.
    ahead: GroupAhead,
    /// \[EXTENSION\] The groups it took up and passed over (RULES.md D2682).
    tally: GroupTally,
}

impl Merged {
    /// The rows of `table` that `merging` gives, `columns` decoded, and only
    /// those `condition` matches, if given. `directory` holds its groups,
    /// taken before its tree is read.
    pub(in crate::engine::rows) fn new(
        table: Arc<RowTable>,
        (merging, directory): (Merging, Arc<Directory>),
        columns: Vec<usize>,
        condition: Option<Conjunction>,
    ) -> Merged {
        let delta = RowTable::entries(&table);
        Merged::of_delta(table, (merging, directory), (columns, condition), delta)
    }

    /// As `new`, of the rows of ids from `range.0` up to, not including,
    /// `range.1`, if given, alone. It is a morsel of a split scan (RULES.md
    /// D290), whose `directory` holds only the groups within them.
    pub(in crate::engine::rows) fn within(
        table: Arc<RowTable>,
        (merging, directory): (Merging, Arc<Directory>),
        (columns, condition): (Vec<usize>, Option<Conjunction>),
        range: (RowId, Option<RowId>),
    ) -> Merged {
        let delta = RowTable::range(&table, range);
        Merged::of_delta(table, (merging, directory), (columns, condition), delta)
    }

    /// The merge of `delta`, the tree's entries it reads, and the groups of
    /// `directory`.
    fn of_delta(
        table: Arc<RowTable>,
        (merging, directory): (Merging, Arc<Directory>),
        (columns, condition): (Vec<usize>, Option<Conjunction>),
        delta: Scan<TreeOf>,
    ) -> Merged {
        let delta = delta.peekable();
        let tally = GroupTally::of(&table.frozen.tallies);
        Merged {
            table,
            merging,
            columns,
            condition,
            delta,
            directory,
            next_group: 0,
            group: None,
            runs: VecDeque::new(),
            frozen: VecDeque::new(),
            ahead: GroupAhead::default(),
            tally,
        }
    }

    /// The row id of the next frozen row, its rows read as they are needed.
    fn next_frozen(&mut self) -> Result<Option<RowId>> {
        while self.frozen.is_empty() {
            if let Some((from, to)) = self.runs.pop_front() {
                self.read_run(from, to)?;
                continue;
            }
            let Some(entry) = self.directory.groups.get(self.next_group).cloned() else { return Ok(None) };
            self.next_group = self.next_group.saturating_add(1);
            // A group the condition cannot match by its summary is passed
            // over unread.
            let matches = entry.summary.may_match(self.condition.as_ref());
            self.tally.group(matches);
            if !matches {
                continue;
            }
            let group = self.table.group_of(&entry, None)?;
            let pages = self.table.pages_for(&group)?;
            let ids = group.row_ids(&pages)?;
            let candidates = read_candidates(&group, &pages, self.condition.as_ref())?;
            self.ahead.take_up(&group, &self.columns, &candidates);
            for (from, to) in candidates {
                let mut at = from;
                while at < to {
                    let end = at.saturating_add(u32::try_from(VECTOR_ROWS).unwrap_or(u32::MAX)).min(to);
                    self.runs.push_back((at, end));
                    at = end;
                }
            }
            let sorted = group.sorted();
            self.group = Some((group, ids));
            if sorted {
                while let Some((from, to)) = self.runs.pop_front() {
                    self.read_run(from, to)?;
                }
                self.frozen.make_contiguous().sort_unstable_by_key(|(id, _)| *id);
            }
        }
        Ok(self.frozen.front().map(|(id, _)| *id))
    }

    /// Reads positions `from` to `to` of the group being read, keeping the
    /// rows the condition matches.
    fn read_run(&mut self, from: u32, to: u32) -> Result<()> {
        let Some((group, ids)) = &self.group else { return Ok(()) };
        let pages = self.table.pages_for(group)?;
        self.ahead.step(&pages);
        let found = rows(group, &pages, self.table.format.types(), &self.columns, (from, to))?;
        let first = usize::try_from(from).unwrap_or(usize::MAX);
        for (n, row) in found.into_iter().enumerate() {
            let Some(&id) = ids.get(first.saturating_add(n)) else { continue };
            if self.condition.as_ref().is_none_or(|c| c.matches(&row)) {
                self.frozen.push_back((id, row));
            }
        }
        Ok(())
    }

    /// The tree's next entry as a row the scan gives, if it gives one.
    fn delta_row(&mut self, id: RowId, newest: Vec<u8>) -> Result<Option<(RowId, Row)>> {
        let Merging::Seen(reader) = self.merging else { return Ok(None) };
        let Some(record) = self.table.visible_from(newest, reader)? else { return Ok(None) };
        let row = self.table.decode(id, &record, Some(&self.columns))?;
        Ok(self.condition.as_ref().is_none_or(|c| c.matches(&row)).then_some((id, row)))
    }

    fn step(&mut self) -> Result<Step> {
        let frozen = self.next_frozen()?;
        let delta = match self.delta.peek() {
            Some(Ok((k, _))) => Some(row_id(k)?),
            Some(Err(_)) => return self.delta.next().transpose().map(|_| Step::Skip),
            None => None,
        };
        // The tree's entry comes first. A frozen row of its id is the same
        // row's, older.
        let Some(d) = delta.filter(|&d| frozen.is_none_or(|f| d <= f)) else {
            return Ok(self.frozen.pop_front().map_or(Step::End, Step::Row));
        };
        if frozen == Some(d) {
            self.frozen.pop_front();
        }
        let Some(Ok((_, newest))) = self.delta.next() else { return Ok(Step::Skip) };
        Ok(self.delta_row(d, newest)?.map_or(Step::Skip, Step::Row))
    }
}

impl Iterator for Merged {
    type Item = Result<(RowId, Row)>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            match self.step() {
                Ok(Step::End) => return None,
                Ok(Step::Row(row)) => return Some(Ok(row)),
                Ok(Step::Skip) => {}
                Err(e) => return Some(Err(e)),
            }
        }
    }
}
