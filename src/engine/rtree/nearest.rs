//! \[DESIGN\] Best-first rectangle distance search. Branch priorities
//! are rounded downward; leaf priorities are rectangle distances. A
//! branch is expanded before an equally distant entry, so rows tied on
//! distance can be returned by row id. The frontier reserves its memory
//! before growing; a canceled caller drops it without reading the rest.
//!
//! The frontier holds each expanded node's items as one run (`runs.rs`).
//! A run is a heap built in place in linear time, ordered with the other
//! runs by its nearest item. Expanding a node costs one heap build and one push,
//! not a logarithmic push for every entry, and the entries of a leaf that
//! a search stops before are never sifted.
//!
//! An entry standing for overflow rows (`overflow.rs`, RULES.md D2752) is
//! queued as the rows from row 0 on, at its rectangle's distance. Popped,
//! it seeks its first row from there and queues that row, and the row
//! popped queues the rows after it. So its rows meet the rectangle's other
//! entries in row-id order, one seek each, and none is held before it is
//! due. Its rectangle and generation are kept once, beside the queue, and
//! its items name them by their place there, so no item is larger than an
//! entry's and the queue's items are as small as a tree of no overflow
//! rows needs (RULES.md D2896).

mod runs;

use std::cmp::Ordering;
use std::sync::Arc;
use std::sync::atomic::Ordering as AtomicOrder;

use super::node::{Entry, Node};
use super::{Pin, RTree, Visit, Visits, corrupt};
use crate::disk::pager::PageId;
use crate::error::{Code, Result, SqlError};
use crate::memory::{MemoryBudget, Reservation};
use crate::spatial::Bounds;
use crate::storage::RowId;
use runs::Runs;

/// Rectangle entries in increasing Euclidean distance, then row-id
/// order. Distances are exact for point and rectangle entries; a geometry
/// represented by a rectangle still needs an exact distance calculation.
/// Entries held throughout appear once. Concurrently changed entries may
/// be omitted, including a new entry nearer than one already returned.
pub struct Nearest {
    tree: RTree,
    query: Bounds,
    metric: Metric,
    queue: Runs<Queued>,
    /// The node read last, its entries' allocation kept for the next.
    scratch: Node,
    held: Reservation,
    /// The rectangle and generation of each entry standing for overflow
    /// rows that was queued, by its place, and the memory they hold.
    overflowed: Vec<(Bounds, u64)>,
    overflowed_held: Reservation,
    failed: bool,
    visits: Visits,
    /// An insertion may enlarge a branch whose old bound is queued. Its
    /// new entry is optional to this scan; omit it if it would go back
    /// before an entry already returned. Entries held throughout remain
    /// ordered by their admissible branch bounds.
    last: Option<(f64, RowId)>,
    _pin: Pin,
}

#[derive(Clone, Copy)]
enum Metric {
    Euclidean,
    LowerBound,
    /// Farthest first. Each priority is the negated upper bound of the
    /// distance, so the least is popped first as with the others (RULES.md
    /// D135).
    UpperBound,
}

impl Metric {
    fn distance(self, entry: Bounds, query: Bounds, leaf: bool) -> f64 {
        match self {
            Self::Euclidean => {
                if leaf {
                    entry.distance(query)
                } else {
                    entry.distance_lower_bound(query)
                }
            }
            Self::LowerBound => entry.distance_lower_bound(query),
            Self::UpperBound => -entry.distance_upper_bound(query),
        }
    }

    /// The root's priority, before every other.
    fn first(self) -> f64 {
        match self {
            Self::Euclidean | Self::LowerBound => 0.0_f64,
            Self::UpperBound => f64::NEG_INFINITY,
        }
    }
}

#[derive(Clone, Copy)]
enum Item {
    Page(Visit),
    Entry(Bounds, RowId),
    /// The overflow rows from a row on of the rectangle and generation at
    /// a place of `Nearest::overflowed`, not yet sought.
    Rows(usize, RowId),
    /// An overflow row of the rectangle and generation at a place of
    /// `Nearest::overflowed`, found.
    Row(usize, RowId),
}

// An item is no larger than an entry's and its tag (RULES.md D2896).
const _: () = assert!(size_of::<Item>() <= size_of::<(Bounds, RowId)>() + size_of::<u64>());

#[derive(Clone, Copy)]
struct Queued {
    distance: f64,
    item: Item,
}

impl Queued {
    fn tie(self) -> (u8, u64) {
        match self.item {
            Item::Page(visit) => (0, visit.id.0),
            Item::Entry(_, row) | Item::Rows(_, row) | Item::Row(_, row) => (1, row),
        }
    }
}

impl Ord for Queued {
    fn cmp(&self, other: &Self) -> Ordering {
        other.distance.total_cmp(&self.distance).then_with(|| other.tie().cmp(&self.tie()))
    }
}

impl PartialOrd for Queued {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Queued {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Queued {}

impl Nearest {
    pub(super) fn new(tree: RTree, query: Bounds, budget: &Arc<MemoryBudget>) -> Result<Nearest> {
        let root = tree.root()?;
        Self::from_root(tree, root, query, budget, Metric::Euclidean)
    }

    pub(super) fn candidates(tree: RTree, query: Bounds, domain: Bounds, budget: &Arc<MemoryBudget>) -> Result<Option<Nearest>> {
        let root = tree.root()?;
        Self::within(tree, root, (query, domain), budget)
    }

    /// Entries in nonincreasing order of their distance's upper bound,
    /// each yielded negated, if the domain certifies them as `candidates`.
    pub(super) fn farthest(tree: RTree, query: Bounds, domain: Bounds, budget: &Arc<MemoryBudget>) -> Result<Option<Nearest>> {
        let root = tree.root()?;
        Self::certified(tree, root, (query, domain), (budget, Metric::UpperBound))
    }

    pub(super) fn within(
        tree: RTree,
        root: Visit,
        (query, domain): (Bounds, Bounds),
        budget: &Arc<MemoryBudget>,
    ) -> Result<Option<Nearest>> {
        Self::certified(tree, root, (query, domain), (budget, Metric::LowerBound))
    }

    fn certified(
        tree: RTree,
        root: Visit,
        (query, domain): (Bounds, Bounds),
        (budget, metric): (&Arc<MemoryBudget>, Metric),
    ) -> Result<Option<Nearest>> {
        if !domain.contains(query) {
            return Ok(None);
        }
        let envelope = root_envelope(&tree, root)?;
        if envelope.is_some_and(|bounds| !domain.contains(bounds)) {
            return Ok(None);
        }
        Self::from_root(tree, root, query, budget, metric).map(Some)
    }

    fn from_root(tree: RTree, root: Visit, query: Bounds, budget: &Arc<MemoryBudget>, metric: Metric) -> Result<Nearest> {
        let held = budget.reserve(0, "the R-tree nearest-neighbour frontier")?;
        let overflowed_held = budget.reserve(0, "the R-tree nearest-neighbour frontier")?;
        let scratch = Node::empty(0, 0);
        let mut nearest = Nearest {
            _pin: tree.pin(),
            tree,
            query,
            metric,
            queue: Runs::new(),
            scratch,
            held,
            overflowed: Vec::new(),
            overflowed_held,
            failed: false,
            visits: Visits::default(),
            last: None,
        };
        let first = Queued { distance: metric.first(), item: Item::Page(root) };
        nearest.queue.add(1, std::iter::once(first), &mut nearest.held)?;
        Ok(nearest)
    }

    /// Adds `visit`'s entries, and its right sibling if it split since its
    /// parent was read, as one run.
    fn expand(&mut self, visit: Visit, distance: f64) -> Result<()> {
        self.visits.count(&self.tree, "its nearest-neighbour traversal contains a cycle")?;
        self.tree.read_into(visit.id, &mut self.scratch)?;
        let node = &self.scratch;
        if node.level != visit.level {
            return Err(corrupt("a nearest-neighbour child is at the wrong level"));
        }
        // A node split since its parent was read is followed to its sibling.
        let split = node.stamp != visit.stamp;
        let sibling = if split {
            let id = node.right.ok_or_else(|| corrupt("a nearest-neighbour split has no sibling"))?;
            self.tree.inner.right_moves.fetch_add(1, AtomicOrder::Relaxed);
            Some(Queued { distance, item: Item::Page(Visit { id, ..visit }) })
        } else {
            None
        };
        let (metric, query, leaf) = (self.metric, self.query, node.level == 0);
        if node.overflowing {
            let more = node.entries.iter().filter(|entry| entry.overflowed()).count();
            let places = self.overflowed.len().checked_add(more).ok_or_else(exhausted)?;
            let bytes = places.checked_mul(size_of::<(Bounds, u64)>()).ok_or_else(exhausted)?;
            self.overflowed_held.resize(bytes)?;
            self.overflowed.try_reserve_exact(more).map_err(|_| exhausted())?;
        }
        let level = node.level.saturating_sub(1);
        let count = node.entries.len().saturating_add(usize::from(sibling.is_some()));
        let overflowed = &mut self.overflowed;
        let entries = node.entries.iter().map(|entry| {
            let priority = metric.distance(entry.bounds, query, leaf);
            let item = if leaf && entry.overflowed() {
                overflowed.push((entry.bounds, entry.id));
                Item::Rows(overflowed.len().saturating_sub(1), 0)
            } else if leaf {
                Item::Entry(entry.bounds, entry.id)
            } else {
                Item::Page(Visit { id: PageId(entry.id), stamp: entry.value, level })
            };
            Queued { distance: priority, item }
        });
        self.queue.add(count, sibling.into_iter().chain(entries), &mut self.held)
    }
}

/// Ancestors enlarge before insertion and commit publication. A snapshot
/// established before this read therefore has every retained visible
/// entry inside this envelope, including a root split not yet posted.
pub(super) fn root_envelope(tree: &RTree, mut visit: Visit) -> Result<Option<Bounds>> {
    let mut envelope = None;
    let mut visits = Visits::default();
    loop {
        visits.count(tree, "its root envelope traversal contains a cycle")?;
        let node = tree.read(visit.id)?;
        if node.level != visit.level {
            return Err(corrupt("a root envelope sibling is at the wrong level"));
        }
        if let Some(bounds) = node.bounds() {
            envelope = Some(envelope.map_or(bounds, |was: Bounds| was.union(bounds)));
        }
        if node.stamp == visit.stamp {
            return Ok(envelope);
        }
        visit.id = node.right.ok_or_else(|| corrupt("a root envelope split has no sibling"))?;
    }
}

impl RTree {
    /// The hull of every entry, its unfinished splits' too, or none of an
    /// empty tree. Ancestors are enlarged before an entry is inserted, so
    /// it holds each entry committed before the call (`root_envelope`).
    ///
    /// # Errors
    ///
    /// Storage errors or malformed links.
    pub fn envelope(&self) -> Result<Option<Bounds>> {
        root_envelope(self, self.root()?)
    }
}

impl Iterator for Nearest {
    type Item = Result<(f64, Bounds, RowId)>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed {
            return None;
        }
        loop {
            let queued = match self.queue.pop() {
                Ok(Some(queued)) => queued,
                Ok(None) => return None,
                Err(error) => return Some(Err(self.fail(error))),
            };
            let (bounds, row) = match queued.item {
                Item::Entry(bounds, row) => (bounds, row),
                Item::Row(place, row) => match self.queue_rows(queued.distance, place, row) {
                    Ok(bounds) => (bounds, row),
                    Err(error) => return Some(Err(self.fail(error))),
                },
                Item::Rows(place, from) => {
                    if let Err(error) = self.seek_row(queued.distance, place, from) {
                        return Some(Err(self.fail(error)));
                    }
                    continue;
                }
                Item::Page(visit) => {
                    if let Err(error) = self.expand(visit, queued.distance) {
                        return Some(Err(self.fail(error)));
                    }
                    continue;
                }
            };
            let earlier = self.last.is_some_and(|(distance, id)| queued.distance.total_cmp(&distance).then(row.cmp(&id)) == Ordering::Less);
            if !earlier {
                self.last = Some((queued.distance, row));
                return Some(Ok((queued.distance, bounds, row)));
            }
        }
    }
}

impl Nearest {
    /// The rectangle and generation at `place` of `overflowed`.
    fn overflowed(&self, place: usize) -> Result<(Bounds, u64)> {
        self.overflowed.get(place).copied().ok_or_else(|| corrupt("a nearest-neighbour overflow item names no entry"))
    }

    /// Queues the overflow rows after `row` of the entry at `place`, if a
    /// row may be left there, and gives the entry's rectangle.
    fn queue_rows(&mut self, distance: f64, place: usize, row: RowId) -> Result<Bounds> {
        let (bounds, _) = self.overflowed(place)?;
        let Some(from) = row.checked_add(1) else { return Ok(bounds) };
        let queued = Queued { distance, item: Item::Rows(place, from) };
        self.queue.add(1, std::iter::once(queued), &mut self.held)?;
        Ok(bounds)
    }

    /// Queues the first overflow row at or after `from` of the entry at
    /// `place`, if there is one.
    fn seek_row(&mut self, distance: f64, place: usize, from: RowId) -> Result<()> {
        let (bounds, generation) = self.overflowed(place)?;
        let marker = Entry { bounds, id: generation, value: 0 };
        let Some(row) = self.tree.overflow_from(&marker, from)? else { return Ok(()) };
        let queued = Queued { distance, item: Item::Row(place, row) };
        self.queue.add(1, std::iter::once(queued), &mut self.held)
    }

    /// Ends the search after `error`, dropping what it queued.
    fn fail(&mut self, error: SqlError) -> SqlError {
        self.failed = true;
        self.queue.clear();
        error
    }
}

fn exhausted() -> SqlError {
    SqlError::new(Code::Resources, "[DESIGN] the R-tree nearest-neighbour frontier cannot allocate more memory")
}
