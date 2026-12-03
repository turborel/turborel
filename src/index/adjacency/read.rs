//! \[DESIGN\] An adjacency index read (RULES.md D34). Path search reads a
//! vertex's steps and degree (`Adjacency`), and the planner reads the
//! entries of an equality of the key's first columns. A vertex's list is read of
//! the compacted adjacency unless the delta marks it, else of the tree
//! (`delta.rs`). An equality of the source's columns alone is a vertex's
//! forward list. One of fewer columns, or of the destination's too, is a
//! prefix of the forward entries. One of an included column is that
//! prefix, each key checked.
//! An index keeping reverse entries alone is read whole, each key checked.
//!
//! What a search gives holds the index, or the compacted adjacency it
//! reads, so neither is freed while it is read.

use std::collections::HashSet;
use std::ops::{Bound, Deref, Range};
use std::sync::Arc;

use super::AdjacencyIndex;
use super::csr::Csr;
use super::keys::{FORWARD, REVERSE, anchored, decode_all, degree_key, degree_of, parse, tag, within};
use super::options::Layout;
use crate::engine::tree::{BLinkTree, Direction as Order, Scan, scan_owned};
use crate::error::{Code, Result, SqlError};
use crate::graph::adjacency::{Direction, Step};
use crate::index::tree_cut::KeyRange;
use crate::index::{ColumnComparison, Entries, Key, MOST_COUNTED, Probe};
use crate::storage::RowId;
use crate::value::{CompOp, Value, compare};

/// An index's tree, reached through the index it holds. A search reads
/// it, so the index outlives the search.
pub struct Held(pub Arc<AdjacencyIndex>);

impl Deref for Held {
    type Target = BLinkTree;
    fn deref(&self) -> &BLinkTree {
        &self.0.tree
    }
}

/// The scan of the keys of `tree` within `range`.
fn scan<T: Deref<Target = BLinkTree>>(tree: T, range: KeyRange) -> Scan<T> {
    scan_owned(tree, range.0, range.1, Order::Forward)
}

/// `prefix` after `tag`.
fn tagged(tag: u8, prefix: &[u8]) -> Vec<u8> {
    [&[tag], prefix].concat()
}

/// Whether `values` equal `key`'s by the comparison rules, each to each.
fn equal(values: &[Value], key: &[Value]) -> bool {
    values.len() == key.len() && values.iter().zip(key).all(|(a, b)| compare(a, b).is_some_and(std::cmp::Ordering::is_eq))
}

/// The error of a probe it does not answer.
fn refused() -> SqlError {
    SqlError::new(Code::Unsupported, "[EXTENSION] the adjacency index method answers equalities of its key's first columns and every entry")
}

/// The values a probe compares the key's first columns equal with, or
/// none for every entry.
///
/// # Errors
///
/// SQLCODE -900 of a probe it does not answer.
fn equalities(probe: &Probe) -> Result<Option<Vec<Value>>> {
    if !cut_probe(probe) {
        return Err(refused());
    }
    match probe {
        Probe::All => Ok(None),
        Probe::Compare { value, .. } => Ok(Some(vec![value.clone()])),
        Probe::Prefix { equal, then: None } => Ok(Some(equal.clone())),
        Probe::Prefix { equal, then: Some((_, value)) } => Ok(Some([equal.as_slice(), std::slice::from_ref(value)].concat())),
        Probe::Columns(_) | Probe::Range { .. } | Probe::Predicate { .. } | Probe::Xml(_) => Err(refused()),
    }
}

/// \[DESIGN\] (RULES.md D1570, D1576) Whether an adjacency index answers,
/// and so cuts, a probe of `probe`'s kind and operators. Those are every
/// entry, comparisons of any columns, which `search` reads by
/// `reverse_plan`, and equalities of the key's first columns. A comparison
/// of the first columns by another operator, a range, a function's call
/// and an XML query it answers none of. It is of the probe's kind and
/// operators alone, as EXPLAIN shows the cut before the read
/// (`index::scan_cut_order`).
pub(in crate::index) fn cut_probe(probe: &Probe) -> bool {
    match probe {
        Probe::All | Probe::Columns(_) | Probe::Prefix { then: None, .. } => true,
        Probe::Compare { op, .. } | Probe::Prefix { then: Some((op, _)), .. } => *op == CompOp::Eq,
        Probe::Range { .. } | Probe::Predicate { .. } | Probe::Xml(_) => false,
    }
}

/// How the entries of an equality are read.
enum Plan {
    /// None, of an equality with null.
    Nothing,
    /// A vertex's forward list, of its source's key exactly.
    Vertex(Vec<u8>),
    /// The entries beginning with `prefix`, each checked by the probe if
    /// it is given.
    Scan(Vec<u8>, Option<Probe>),
}

/// How the entries whose first columns equal `equal` are read in `layout`.
fn plan(layout: &Layout, equal: &[Value]) -> Plan {
    let check = Some(Probe::Prefix { equal: equal.to_vec(), then: None });
    if !layout.kept.keeps(Direction::Out) {
        return Plan::Scan(vec![tag(Direction::In)], check);
    }
    let fixed = equal.len().min(layout.endpoints());
    let Some((prefix, checked)) = anchored(equal.get(..fixed).unwrap_or_default(), &layout.types) else { return Plan::Nothing };
    if checked || equal.len() > fixed {
        return Plan::Scan(tagged(FORWARD, &prefix), check);
    }
    if equal.len() == layout.source { Plan::Vertex(prefix) } else { Plan::Scan(tagged(FORWARD, &prefix), None) }
}

/// The entries of `tree` beginning with `prefix`, keys in column order,
/// those `check` does not answer left out.
fn entries<T: Deref<Target = BLinkTree> + Send>(
    tree: T,
    layout: &Arc<Layout>,
    (prefix, check): (&[u8], Option<Probe>),
) -> impl Iterator<Item = Result<(Key, RowId)>> + Send + use<T> {
    entries_in(tree, layout, (within(prefix), check))
}

/// The entries of `tree` whose keys lie within `range`, keys in column
/// order, those `check` does not answer left out.
pub(super) fn entries_in<T: Deref<Target = BLinkTree> + Send>(
    tree: T,
    layout: &Arc<Layout>,
    (range, check): (KeyRange, Option<Probe>),
) -> impl Iterator<Item = Result<(Key, RowId)>> + Send + use<T> {
    let layout = Arc::clone(layout);
    scan(tree, range).filter_map(move |entry| {
        let found = entry.and_then(|(key, _)| {
            let parsed = parse(&key, &layout)?;
            Ok((parsed.key(&layout)?, parsed.row))
        });
        match found {
            Ok((key, row)) => check.as_ref().is_none_or(|p| p.answers(&key.0)).then_some(Ok((key, row))),
            Err(e) => Some(Err(e)),
        }
    })
}

/// A vertex's forward list read of a compacted adjacency, as its entries.
struct Compacted {
    csr: Arc<Csr>,
    layout: Arc<Layout>,
    /// The source's values, as its key holds them.
    source: Vec<Value>,
    at: Range<usize>,
}

impl Iterator for Compacted {
    type Item = Result<(Key, RowId)>;

    fn next(&mut self) -> Option<Self::Item> {
        let at = self.at.next()?;
        Some(self.csr.step(Direction::Out, at).and_then(|(other, row, included)| {
            let mut values = self.source.clone();
            values.extend(decode_all(other, self.layout.destination_types())?);
            values.extend(decode_all(included, self.layout.included_types())?);
            Ok((Key(values), row))
        }))
    }
}

/// `search`. It gives every entry, or those of an equality of the first
/// columns, or those comparisons of other columns answer. Equalities of
/// the destination's columns alone read a vertex's reverse list if it is
/// kept, so the search walks the other way (\[GS §16 R16.1\]). Other
/// comparisons read every entry, each checked.
pub fn search(index: &Arc<AdjacencyIndex>, probe: &Probe) -> Entries {
    if let Probe::Columns(each) = probe {
        let (prefix, check) = reverse_plan(&index.layout, each, probe);
        return Box::new(entries(Held(Arc::clone(index)), &index.layout, (&prefix, check)));
    }
    let equal = match equalities(probe) {
        Ok(Some(equal)) => equal,
        Ok(None) => {
            let first = index.layout.kept.directions().first().copied().unwrap_or(Direction::Out);
            return Box::new(entries(Held(Arc::clone(index)), &index.layout, (&[tag(first)], None)));
        }
        Err(e) => return Box::new(std::iter::once(Err(e))),
    };
    match plan(&index.layout, &equal) {
        Plan::Nothing => Box::new(std::iter::empty()),
        Plan::Vertex(vertex) => match (index.delta.csr(Direction::Out, &vertex), decode_all(&vertex, index.layout.source_types())) {
            (Ok(Some(csr)), Ok(source)) => {
                let at = csr.span(Direction::Out, &vertex);
                Box::new(Compacted { csr, layout: Arc::clone(&index.layout), source, at })
            }
            (Ok(None), Ok(_)) => Box::new(entries(Held(Arc::clone(index)), &index.layout, (&tagged(FORWARD, &vertex), None))),
            (Err(e), Ok(_) | Err(_)) | (Ok(_), Err(e)) => Box::new(std::iter::once(Err(e))),
        },
        Plan::Scan(prefix, check) => Box::new(entries(Held(Arc::clone(index)), &index.layout, (&prefix, check))),
    }
}

/// \[DESIGN\] (RULES.md D1576) The range of tree keys `probe` reads in
/// `layout`, and the probe each key read is checked by, if any. It is the
/// range `search` scans, and of a vertex's forward list, which `search`
/// may read of the compacted adjacency, the tree's entries of the list,
/// which are the same. An equality with null reads an empty range. None
/// of a probe it does not answer.
pub(super) fn tree_range(layout: &Layout, probe: &Probe) -> Option<(KeyRange, Option<Probe>)> {
    if !cut_probe(probe) {
        return None;
    }
    let (prefix, check) = if let Probe::Columns(each) = probe {
        reverse_plan(layout, each, probe)
    } else {
        match equalities(probe).ok()? {
            None => (vec![tag(layout.kept.directions().first().copied().unwrap_or(Direction::Out))], None),
            Some(equal) => match plan(layout, &equal) {
                Plan::Nothing => return Some(((Bound::Excluded(Vec::new()), Bound::Excluded(Vec::new())), None)),
                Plan::Vertex(vertex) => (tagged(FORWARD, &vertex), None),
                Plan::Scan(prefix, check) => (prefix, check),
            },
        }
    };
    Some((within(&prefix), check))
}

/// How the entries `each` answers are read in `layout`. Equalities of the
/// destination's columns, in order, of an index keeping reverse entries,
/// read the destination's reverse entries, unchecked if its bytes alone
/// select them. Others read every entry of the first direction kept, each
/// checked by `probe`.
fn reverse_plan(layout: &Layout, each: &[ColumnComparison], probe: &Probe) -> (Vec<u8>, Option<Probe>) {
    let destination = layout.source..layout.endpoints();
    let exact = each.len() == destination.len()
        && each.iter().zip(destination).all(|(c, at)| c.column == at && c.op == CompOp::Eq)
        && layout.kept.keeps(Direction::In);
    let values: Vec<Value> = each.iter().map(|c| c.value.clone()).collect();
    match exact.then(|| anchored(&values, layout.destination_types())).flatten() {
        Some((prefix, false)) => (tagged(REVERSE, &prefix), None),
        Some((prefix, true)) => (tagged(REVERSE, &prefix), Some(probe.clone())),
        None => {
            let first = layout.kept.directions().first().copied().unwrap_or(Direction::Out);
            (vec![tag(first)], Some(probe.clone()))
        }
    }
}

/// The rows with an entry of `tree` under `key`, of `layout`. They are
/// its vertex's entries reaching its other end with its included columns.
///
/// # Errors
///
/// SQLCODE -910 if `key` is not of the layout.
pub fn rows_of<T: Deref<Target = BLinkTree> + Send>(
    tree: T,
    layout: &Arc<Layout>,
    key: &Key,
) -> Result<impl Iterator<Item = Result<RowId>> + Send + use<T>> {
    let parts = super::keys::Encoded::of(key, layout)?;
    let direction = layout.kept.directions().first().copied().unwrap_or(Direction::Out);
    let (vertex, other) = parts.ends(direction);
    let prefix = [&[tag(direction)], vertex, other].concat();
    let (layout, included) = (Arc::clone(layout), parts.included);
    Ok(scan(tree, within(&prefix)).filter_map(move |entry| {
        let found = entry.and_then(|(bytes, _)| {
            let parsed = parse(&bytes, &layout)?;
            Ok((parsed.included == included.as_slice()).then_some(parsed.row))
        });
        found.transpose()
    }))
}

/// Whether `row` has an entry of `tree` under `key`, of `layout`, as
/// `rows_of` would give it, by one look up of the entry, kept by its ends,
/// then row id (`Index::holds`).
///
/// # Errors
///
/// As reading it.
pub fn holds(tree: &BLinkTree, layout: &Layout, key: &Key, row: RowId) -> Result<bool> {
    let parts = super::keys::Encoded::of(key, layout)?;
    let direction = layout.kept.directions().first().copied().unwrap_or(Direction::Out);
    crate::index::visited(1);
    Ok(tree.get(&super::keys::entry_key(direction, parts.ends(direction), row, &parts.included))?.is_some())
}

impl AdjacencyIndex {
    /// `estimate`. It is a vertex's degree for an equality of its source,
    /// and otherwise the entries counted, up to `MOST_COUNTED`.
    pub(super) fn estimated(&self, probe: &Probe) -> Option<usize> {
        let equal = equalities(probe).ok()??;
        let (prefix, check) = match plan(&self.layout, &equal) {
            Plan::Nothing => return Some(0),
            Plan::Vertex(vertex) => return self.listed(Direction::Out, &vertex).ok().and_then(|n| usize::try_from(n).ok()),
            Plan::Scan(prefix, check) => (prefix, check),
        };
        let mut counted = 0_usize;
        for entry in scan(&self.tree, within(&prefix)) {
            let (key, _) = entry.ok()?;
            let answers = match check.as_ref() {
                Some(p) => p.answers(&parse(&key, &self.layout).and_then(|e| e.key(&self.layout)).ok()?.0),
                None => true,
            };
            counted = counted.saturating_add(usize::from(answers));
            if counted > MOST_COUNTED {
                return None;
            }
        }
        Some(counted)
    }

    /// The entries under the vertex of key bytes `vertex` in `direction`,
    /// of its compacted adjacency or its degree.
    fn listed(&self, direction: Direction, vertex: &[u8]) -> Result<u64> {
        if let Some(csr) = self.delta.csr(direction, vertex)? {
            return Ok(u64::try_from(csr.span(direction, vertex).len()).unwrap_or(u64::MAX));
        }
        self.tree.get(&degree_key(direction, vertex))?.map_or(Ok(0), |v| degree_of(&v))
    }

    /// `Adjacency::steps`. A vertex's entries make its steps, and entries
    /// alike but for their included columns, which are adjacent, make one.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `vertex` is not a key of the vertex's columns; the
    /// tree's.
    pub(super) fn steps_of(&self, vertex: &Key, direction: Direction, out: &mut Vec<Step>) -> Result<()> {
        let other_types = self.layout.ends(direction).1;
        if self.layout.kept.keeps(direction)
            && let Some((prefix, false)) = self.anchored(vertex, direction)?
            && let Some(csr) = self.delta.csr(direction, &prefix)?
        {
            return csr.steps(direction, &prefix, other_types, out);
        }
        let mut seen: HashSet<(Vec<u8>, RowId)> = HashSet::new();
        let mut last: Option<(Vec<u8>, RowId)> = None;
        self.reaching(vertex, direction, &mut |other, row| {
            let step = (other.to_vec(), row);
            let again = if self.layout.kept.keeps(direction) { last.as_ref() == Some(&step) } else { !seen.insert(step.clone()) };
            if !again {
                out.push(Step { edge: row, vertex: Key(decode_all(other, other_types)?) });
                last = Some(step);
            }
            Ok(())
        })
    }

    /// The bytes of `vertex` as a prefix in `direction` (`anchored`).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `vertex` is not a key of the vertex's columns.
    pub(super) fn anchored(&self, vertex: &Key, direction: Direction) -> Result<Option<(Vec<u8>, bool)>> {
        let vertex_types = self.layout.ends(direction).0;
        if vertex.0.len() != vertex_types.len() {
            return Err(SqlError::new(
                Code::Api,
                format!("[DESIGN] a vertex of {} values for {} columns", vertex.0.len(), vertex_types.len()),
            ));
        }
        Ok(anchored(&vertex.0, vertex_types))
    }

    /// Calls `each` with the other end's key bytes and the row of each
    /// entry of the tree under `vertex` in `direction`. They are of its
    /// list if it is kept, else of every entry the other way that reaches it.
    ///
    /// # Errors
    ///
    /// As `anchored`; the tree's; `each`'s.
    fn reaching(&self, vertex: &Key, direction: Direction, each: &mut impl FnMut(&[u8], RowId) -> Result<()>) -> Result<()> {
        let Some((prefix, checked)) = self.anchored(vertex, direction)? else { return Ok(()) };
        let vertex_types = self.layout.ends(direction).0;
        let kept = self.layout.kept.keeps(direction);
        let other = self.layout.kept.directions().first().copied().unwrap_or(Direction::Out);
        let start = if kept { tagged(tag(direction), &prefix) } else { vec![tag(other)] };
        for entry in scan(&self.tree, within(&start)) {
            let (key, _) = entry?;
            let parsed = parse(&key, &self.layout)?;
            // Kept the other way, the entry's other end is the vertex.
            let (under, reached) = if kept { (parsed.vertex, parsed.other) } else { (parsed.other, parsed.vertex) };
            if (!kept || checked) && !equal(&decode_all(under, vertex_types)?, &vertex.0) {
                continue;
            }
            each(reached, parsed.row)?;
        }
        Ok(())
    }

    /// `Adjacency::degree`, the entries under `vertex` in `direction`. They
    /// are read of its compacted adjacency or its degree's key if kept,
    /// and counted otherwise.
    ///
    /// # Errors
    ///
    /// As `steps_of`.
    pub(super) fn degree_of(&self, vertex: &Key, direction: Direction) -> Result<u64> {
        if self.layout.kept.keeps(direction)
            && let Some((prefix, false)) = self.anchored(vertex, direction)?
        {
            return self.listed(direction, &prefix);
        }
        let mut n = 0_u64;
        self.reaching(vertex, direction, &mut |_, _| {
            n = n.saturating_add(1);
            Ok(())
        })?;
        Ok(n)
    }
}
