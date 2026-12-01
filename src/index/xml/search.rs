//! \[EXTENSION\] An XML index's lookups, read as they are taken (RULES.md
//! D106). The paths a lookup's pattern may match are found in the
//! dictionary by the tokens its last steps fix, each matched step by step
//! (`lookup.rs`). Then `xml_path` reads each matching path's entries in
//! each range of values. `xml_value` reads each range's entries, their
//! paths matched. `xml_property` reads each matching path's entries of the
//! row asked, or every entry, each checked, if no row is asked. Then come
//! the rows of a value that is not one document node, of which a caller's
//! query may raise an error its entries do not show (`documents.rs`).
//!
//! A row is given once (`XmlSearch::rows`). The set of those given spills
//! to a work area past `ONCE_BYTES` (RULES.md D38). A probe of several
//! lookups (`XmlProbe`) gives the rows any of them gives, each once, or the
//! rows each of them gives. For the latter the rows of the first are kept
//! in such a set, each marked by the last lookup it was found by, and the
//! rows of the last are given as they are read [Pal et al. §3.3].

use std::collections::HashMap;
use std::ops::Bound;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::cut::RowSpan;
use super::keys::{Cursor, DOCUMENTS, ENTRIES, MARKS, OTHERS, ROW, after, ordinal_of, parse_entry};
use super::lookup::{Resolved, ValueRange, XmlCost, XmlLookup, XmlQuery, value_ranges};
use super::probe::XmlProbe;
use super::{Held, Method, VALUE_PREFIX_BYTES, XmlIndex};
use crate::engine::tree::{Direction, Scan, scan_of};
use crate::error::{Code, Result, SqlError};
use crate::index::{MOST_COUNTED, RowIds};
use crate::spill::map::SpillMap;
use crate::spill::{DEFAULT_SPILL_BATCH, ListSpace, WORK_FLOOR};
use crate::storage::RowId;
use crate::sync::lock_builtin;

/// \[DESIGN\] The bytes of the rows a lookup has given, held to give each
/// once, before they spill. It is an operator's own, by default.
const ONCE_BYTES: usize = WORK_FLOOR;
/// \[DESIGN\] The most paths whose match a lookup remembers at once, so it
/// matches each once while memory holds them, and forgets them past it.
const MOST_REMEMBERED: usize = 4_096;

/// A lookup's rows, an entry's at a time, with each row as often as it
/// has entries.
type Found = Box<dyn Iterator<Item = Result<RowId>> + Send>;

/// The keys from `low` up to `high`.
fn scan(index: &Arc<XmlIndex>, low: &[u8], high: &Bound<Vec<u8>>, seeks: &AtomicUsize) -> Scan<Held> {
    seeks.fetch_add(1, Ordering::Relaxed);
    scan_of(Held(Arc::clone(index)), Bound::Included(low), high.as_ref().map(Vec::as_slice), Direction::Forward)
}

/// The keys of each range of `values`, or of every value if none, after
/// `prefix`, each with its key, and whether each must be checked against
/// the ranges.
fn ranged(index: &Arc<XmlIndex>, prefix: &[u8], values: Option<&[ValueRange]>, seeks: &Arc<AtomicUsize>) -> Vec<Scan<Held>> {
    match values {
        None => vec![scan(index, prefix, &after(prefix), seeks)],
        Some(ranges) => {
            ranges.iter().map(|r| scan(index, &[prefix, &r.low].concat(), &Bound::Excluded([prefix, &r.high].concat()), seeks)).collect()
        }
    }
}

/// The rows each entry of `scans` names, those of `row` alone if given,
/// of a path `paths` matches and a value in `values` if they are given.
fn rows_of(scans: Vec<Scan<Held>>, (method, row): (Method, Option<RowId>), checks: Checks) -> Found {
    let mut checks = checks;
    Box::new(scans.into_iter().flatten().filter_map(move |found| {
        let kept = found.and_then(|(key, _)| {
            let (path, value, at) = parse_entry(method, &key)?;
            let wanted = row.is_none_or(|r| r == at) && checks.values.as_ref().is_none_or(|v| v.iter().any(|r| r.holds(value)));
            Ok((wanted && checks.path(path)?).then_some(at))
        });
        kept.transpose()
    }))
}

/// What each entry read is checked by. Its path is matched, as remembered,
/// and its value is checked in a range, if they are given.
struct Checks {
    paths: Option<(Arc<XmlIndex>, Arc<Resolved>)>,
    remembered: HashMap<u64, bool>,
    values: Option<Vec<ValueRange>>,
}

impl Checks {
    /// Whether path id `path` matches, if paths are checked.
    fn path(&mut self, path: u64) -> Result<bool> {
        let Some((index, resolved)) = &self.paths else { return Ok(true) };
        if let Some(&known) = self.remembered.get(&path) {
            return Ok(known);
        }
        let matched = match index.dictionary().path_of(path)? {
            Some(tokens) => resolved.matches(&tokens)?,
            None => false,
        };
        if self.remembered.len() >= MOST_REMEMBERED {
            self.remembered.clear();
        }
        self.remembered.insert(path, matched);
        Ok(matched)
    }
}

/// The ids of the paths of the dictionary `resolved` matches, as they
/// are read.
pub(super) fn matched_paths(
    index: &Arc<XmlIndex>,
    resolved: Arc<Resolved>,
    seeks: &AtomicUsize,
) -> Box<dyn Iterator<Item = Result<u64>> + Send> {
    if resolved.exact {
        seeks.fetch_add(1, Ordering::Relaxed);
        return Box::new(index.dictionary().path(&resolved.prefix, false).transpose().into_iter());
    }
    let from = [&[super::keys::PATHS][..], &resolved.prefix].concat();
    let paths = scan(index, &from, &after(&from), seeks);
    Box::new(paths.filter_map(move |found| {
        let matched = found.and_then(|(key, value)| {
            let path = key.get(1..).unwrap_or_default();
            resolved.matches(path)?.then(|| super::dictionary::id_of(&value)).transpose()
        });
        matched.transpose()
    }))
}

/// Marks in `kept` each row each of `found`'s lookups gives, by how many
/// of them gave it, in turn. A row given by the first `n` is marked `n`.
/// It returns how many lookups there were.
///
/// # Errors
///
/// The lookups' and the set's, and SQLCODE -900 of more than `u8::MAX`
/// lookups.
fn mark_every(kept: &mut SpillMap, found: &mut [Found]) -> Result<u8> {
    let mut lookups = 0_u8;
    for each in found.iter_mut() {
        for row in each {
            let bytes = row?.to_be_bytes();
            if lookups == 0 || kept.get(&bytes)?.as_deref() == Some(&[lookups][..]) {
                kept.insert(&bytes, &[lookups.saturating_add(1)])?;
            }
        }
        lookups = lookups
            .checked_add(1)
            .ok_or_else(|| SqlError::new(Code::Unsupported, "[DESIGN] an XML probe reads at most 255 lookups (RULES.md D18, D106)"))?;
    }
    Ok(lookups)
}

impl XmlIndex {
    /// The rows of each entry `lookup` reads, and the seeks it made, as
    /// they are taken, then those of a value not one document node.
    /// Of a part, only the rows of `span` (`cut.rs`, RULES.md D1575).
    pub(super) fn found(self: &Arc<Self>, lookup: &XmlLookup, seeks: &Arc<AtomicUsize>, span: RowSpan) -> Result<Found> {
        let others = match lookup.row {
            Some(row) => self.others(Some(row), seeks),
            None => {
                let (low, high) = span.keys(&[OTHERS]);
                Box::new(scan(self, &low, &high, seeks).map(|found| found.and_then(|(key, _)| Cursor { bytes: &key, at: 1 }.row())))
            }
        };
        let found = self.of_entries(lookup, seeks, span)?.chain(others);
        if span.whole() {
            return Ok(Box::new(found));
        }
        Ok(Box::new(found.filter(move |row| row.as_ref().ok().is_none_or(|row| span.holds(*row)))))
    }

    /// The rows of a value not one document node, of `row` alone if
    /// given, each as often as it is marked, as they are taken.
    pub(super) fn others(self: &Arc<Self>, row: Option<RowId>, seeks: &AtomicUsize) -> Found {
        let mut prefix = vec![OTHERS];
        prefix.extend(row.iter().flat_map(|r| r.to_be_bytes()));
        Box::new(scan(self, &prefix, &after(&prefix), seeks).map(|found| found.and_then(|(key, _)| Cursor { bytes: &key, at: 1 }.row())))
    }

    /// The rows of each entry `lookup` reads, and the seeks it made, as
    /// they are taken, or none if a name it tests has no token.
    /// Of `xml_property` asked of no row it reads only the rows of `span`.
    fn of_entries(self: &Arc<Self>, lookup: &XmlLookup, seeks: &Arc<AtomicUsize>, span: RowSpan) -> Result<Found> {
        let Some(resolved) = lookup.pattern.resolve(&self.dictionary())? else { return Ok(Box::new(std::iter::empty())) };
        let resolved = Arc::new(resolved);
        let values = value_ranges(&lookup.comparisons, VALUE_PREFIX_BYTES);
        let by_path = |prefix: fn(u64, Option<RowId>) -> Vec<u8>| -> Found {
            let (index, seeks, values, row, method) = (Arc::clone(self), Arc::clone(seeks), values.clone(), lookup.row, self.method);
            Box::new(matched_paths(self, Arc::clone(&resolved), seeks.as_ref()).flat_map(move |path| match path {
                Ok(path) => {
                    let scans = ranged(&index, &prefix(path, row), values.as_deref(), &seeks);
                    rows_of(scans, (method, row), Checks { paths: None, remembered: HashMap::new(), values: None })
                }
                Err(e) => Box::new(std::iter::once(Err(e))),
            }))
        };
        Ok(match (self.method, lookup.row) {
            (Method::Path, None | Some(_)) => by_path(|path, _| [&[ENTRIES][..], &ordinal_of(path)].concat()),
            (Method::Property, Some(_)) => {
                by_path(|path, row| [&[ENTRIES][..], &row.unwrap_or_default().to_be_bytes(), &ordinal_of(path)].concat())
            }
            (Method::Value, None | Some(_)) => {
                let scans = ranged(self, &[ENTRIES], values.as_deref(), seeks);
                rows_of(scans, (self.method, lookup.row), self.checks(resolved, None))
            }
            (Method::Property, None) => {
                let (low, high) = span.keys(&[ENTRIES]);
                let scans = vec![scan(self, &low, &high, seeks)];
                rows_of(scans, (self.method, None), self.checks(resolved, values))
            }
            (Method::Primary, None | Some(_)) => {
                let query = XmlQuery::of(lookup.clone());
                Box::new(self.primary_answers(&query).map(|answer| answer.map(|(row, _)| row)))
            }
        })
    }

    /// The checks of entries read across paths, by `resolved`, and by
    /// `values` if given.
    fn checks(self: &Arc<Self>, resolved: Arc<Resolved>, values: Option<Vec<ValueRange>>) -> Checks {
        Checks { paths: Some((Arc::clone(self), resolved)), remembered: HashMap::new(), values }
    }

    /// The rows `lookup` may select, each once, as they are taken.
    pub(super) fn lookup_rows(self: Arc<Self>, lookup: &XmlLookup) -> RowIds {
        match self.found(lookup, &Arc::default(), RowSpan::ALL) {
            Ok(found) => self.once(found),
            Err(e) => Box::new(std::iter::once(Err(e))),
        }
    }

    /// The rows `probe` gives, each once, as they are taken, of every
    /// lookup or of any.
    pub(super) fn probe_rows(self: Arc<Self>, probe: &XmlProbe) -> RowIds {
        self.probe_rows_in(probe, RowSpan::ALL)
    }

    /// `probe_rows` of the rows of `span` alone, a part (RULES.md D1575).
    pub(super) fn probe_rows_in(self: Arc<Self>, probe: &XmlProbe, span: RowSpan) -> RowIds {
        let found: Result<Vec<Found>> = probe.lookups.iter().map(|l| self.found(l, &Arc::default(), span)).collect();
        let mut found = match found {
            Ok(found) => found,
            Err(e) => return Box::new(std::iter::once(Err(e))),
        };
        if probe.any || found.len() < 2 {
            return self.once(Box::new(found.into_iter().flatten()));
        }
        let empty: Found = Box::new(std::iter::empty());
        let last = found.pop().unwrap_or(empty);
        let mut kept = SpillMap::new(self.space());
        let mut marked = None;
        Box::new(last.filter_map(move |row| {
            let kept_row = row.and_then(|r| {
                let rows = if let Some(rows) = marked {
                    rows
                } else {
                    let rows = mark_every(&mut kept, &mut found)?;
                    marked = Some(rows);
                    rows
                };
                let bytes = r.to_be_bytes();
                if kept.get(&bytes)?.as_deref() != Some(&[rows][..]) {
                    return Ok(None);
                }
                kept.insert(&bytes, &[rows.saturating_add(1)])?;
                Ok(Some(r))
            });
            kept_row.transpose()
        }))
    }

    /// The rows holding a value, each once, of every entry, `Probe::All`,
    /// those of `span` alone. A row's marks of two values, as two of its
    /// versions hold, are one pair of the null key, given once (D85,
    /// D443). The marks are in order of value, not of row, so the rows
    /// given are kept, and a part reads every mark.
    pub(super) fn every_in(self: &Arc<Self>, span: RowSpan) -> RowIds {
        let marks = scan(self, &[MARKS], &Bound::Excluded(vec![DOCUMENTS]), &AtomicUsize::new(0));
        let rows = marks.map(|found| {
            let key = found?.0;
            Cursor { bytes: &key, at: key.len().saturating_sub(ROW) }.row()
        });
        let kept = rows.filter(move |row| row.as_ref().ok().is_none_or(|row| span.holds(*row)));
        self.once(Box::new(kept))
    }

    /// The space a set of rows is kept in, spilling to a work area.
    fn space(&self) -> ListSpace {
        let areas = lock_builtin(&self.work).clone();
        ListSpace { limit: ONCE_BYTES, batch: DEFAULT_SPILL_BATCH, areas, types: crate::value::types::TypeRegistry::default() }
    }

    /// The rows of `found`, each once.
    fn once(&self, found: Found) -> RowIds {
        let mut given = SpillMap::new(self.space());
        Box::new(found.filter_map(move |row| {
            let first = row.and_then(|r| {
                let bytes: [u8; ROW] = r.to_be_bytes();
                if given.contains(&bytes)? {
                    return Ok(None);
                }
                given.insert(&bytes, &[])?;
                Ok(Some(r))
            });
            first.transpose()
        }))
    }

    /// What `lookup` costs. It counts its entries to `MOST_COUNTED`, and its
    /// seeks, each its tree's height.
    pub(super) fn lookup_cost(self: &Arc<Self>, lookup: &XmlLookup) -> XmlCost {
        if self.method == Method::Primary {
            return self.primary_cost(lookup);
        }
        let seeks = Arc::new(AtomicUsize::new(0));
        let Ok(found) = self.found(lookup, &seeks, RowSpan::ALL) else { return XmlCost { entries: None, pages: None } };
        let mut entries = Some(0_usize);
        for row in found {
            if row.is_err() {
                return XmlCost { entries: None, pages: None };
            }
            entries = entries.map(|n| n.saturating_add(1)).filter(|&n| n <= MOST_COUNTED);
            if entries.is_none() {
                break;
            }
        }
        let height = self.tree.height().ok().map(f64::from);
        let seeks = u32::try_from(seeks.load(Ordering::Relaxed)).map_or(f64::from(u32::MAX), f64::from);
        XmlCost { entries, pages: height.map(|h| h * seeks) }
    }
}
