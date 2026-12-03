//! \[DESIGN\] A json index read (RULES.md D34). It finds the documents
//! posting what a call asks (`need.rs`) by its rarest part's postings, each
//! then looked up in the others' by one descent, and merges ORs in order.
//! It adds every document posting `UNREAD`. It also reads every document,
//! by its entries, and the rows of a document, by its hash.
//!
//! A search holds a leaf of each posting list it merges, and what it gives
//! holds the index, so its pages are not freed while it is read.

use std::ops::{Bound, Deref};
use std::sync::Arc;

use super::JsonIndex;
use super::document::{hash_in, hash_key};
use super::keys::{
    DOC_BYTES, DOCUMENT, Doc, HASHED, count_key, count_of, document_of, hashed_doc, hashed_key, hashed_range, hashed_row, parts,
    posting_doc, posting_key, posting_prefix, posting_range, tag_range,
};
use super::need::{Need, need_of};
use super::terms::{Term, UNREAD};
use crate::engine::tree::{BLinkTree, Direction, Scan, scan_of, scan_owned};
use crate::error::{Code, Result, SqlError};
use crate::index::tree_cut::KeyRange;
use crate::index::{Entries, Probe, RowIds};
use crate::storage::RowId;

/// Documents found, each once, in order of hash and row, or of row for
/// `every`.
type Docs = Box<dyn Iterator<Item = Result<Doc>> + Send>;

/// \[DESIGN\] (RULES.md D1574) A range of documents, by the bytes of
/// their hash and then their row, as a posting points at them.
pub(super) type DocRange = KeyRange;

/// An index's tree, reached through the index it holds. A search reads
/// it, so the index outlives the search.
struct Held(Arc<JsonIndex>);

impl Deref for Held {
    type Target = BLinkTree;
    fn deref(&self) -> &BLinkTree {
        &self.0.tree
    }
}

/// The scan of `index`'s keys from `low` to `high`, both included,
/// holding it.
fn scan(index: &Arc<JsonIndex>, (low, high): (Vec<u8>, Vec<u8>)) -> Scan<Held> {
    scan_of(Held(Arc::clone(index)), Bound::Included(&low), Bound::Included(&high), Direction::Forward)
}

/// The documents posting `term` within `range`.
fn postings(index: &Arc<JsonIndex>, term: &Term, range: &DocRange) -> Docs {
    let (low, high) = posting_range(term, None);
    let tagged = tagged_range(&posting_prefix(term), range, (low, high));
    let found = scan_owned(Held(Arc::clone(index)), tagged.0, tagged.1, Direction::Forward);
    Box::new(found.map(|entry| posting_doc(&entry?.0)))
}

/// \[DESIGN\] (RULES.md D1574) The range of keys beginning `prefix`
/// whose rest lies within the range of docs `range`, within `low` and
/// `high` included, the keys of every doc after `prefix`.
fn tagged_range(prefix: &[u8], range: &DocRange, (low, high): (Vec<u8>, Vec<u8>)) -> DocRange {
    let tag = |doc: &Vec<u8>| [prefix, doc].concat();
    let lower = match &range.0 {
        Bound::Included(doc) => Bound::Included(tag(doc)),
        Bound::Excluded(doc) => Bound::Excluded(tag(doc)),
        Bound::Unbounded => Bound::Included(low),
    };
    let upper = match &range.1 {
        Bound::Included(doc) => Bound::Included(tag(doc).min(high)),
        Bound::Excluded(doc) => Bound::Excluded(tag(doc)),
        Bound::Unbounded => Bound::Included(high),
    };
    (lower, upper)
}

/// Every document within `range`, by its hash's entries, in the order of
/// hash and row.
fn hashed(index: &Arc<JsonIndex>, range: &DocRange) -> Docs {
    let low = vec![HASHED];
    let high = [&low[..], &[u8::MAX; DOC_BYTES + 1]].concat();
    let tagged = tagged_range(&low, range, (low.clone(), high));
    let found = scan_owned(Held(Arc::clone(index)), tagged.0, tagged.1, Direction::Forward);
    Box::new(found.map(|entry| hashed_doc(&entry?.0)))
}

/// The error of a probe it does not answer.
fn refused() -> SqlError {
    SqlError::new(Code::Unsupported, "[EXTENSION] the json index method answers SQL/JSON calls and every entry, no comparison")
}

/// `search`. It gives every document for `Probe::All`. For a call it gives
/// those posting what it asks and every one posting `UNREAD`, or every
/// document if it asks nothing.
pub(super) fn search(index: &Arc<JsonIndex>, probe: &Probe) -> Entries {
    search_within(index, probe, None)
}

/// \[DESIGN\] (RULES.md D1574) `search`, of a call only the documents
/// within `range` if it is given, in the order of hash and row.
pub(super) fn search_within(index: &Arc<JsonIndex>, probe: &Probe, range: Option<&DocRange>) -> Entries {
    let every_doc = (Bound::Unbounded, Bound::Unbounded);
    let found: Docs = match probe {
        Probe::All => every(index),
        Probe::Predicate { predicate, value } => {
            let Some(call) = predicate.function.0.json_probe() else { return Box::new(std::iter::once(Err(refused()))) };
            match (need_of(&call, value, index.shape), range) {
                (Need::Every, None) => every(index),
                (Need::Every, Some(range)) => hashed(index, range),
                (need @ Need::Term(_), range) | (need @ Need::And(_), range) | (need @ Need::Or(_), range) => {
                    let range = range.unwrap_or(&every_doc);
                    Box::new(Union::of(vec![drive(index, &need, range), postings(index, &UNREAD, range)]))
                }
            }
        }
        Probe::Columns(_) | Probe::Compare { .. } | Probe::Prefix { .. } | Probe::Range { .. } | Probe::Xml(_) => {
            return Box::new(std::iter::once(Err(refused())));
        }
    };
    Box::new(found.map(|doc| {
        let (hash, row) = parts(&doc?);
        Ok((hash_key(&hash), row))
    }))
}

/// \[DESIGN\] (RULES.md D1574) The entries of every document whose
/// entry's key lies within `range`, a part of `Probe::All`, in row order.
pub(super) fn every_within(index: &Arc<JsonIndex>, range: KeyRange) -> Entries {
    let found = scan_owned(Held(Arc::clone(index)), range.0, range.1, Direction::Forward);
    Box::new(found.map(|entry| {
        let (hash, row) = parts(&document_of(&entry?.0)?);
        Ok((hash_key(&hash), row))
    }))
}

/// Every document, by its entries, in row order.
fn every(index: &Arc<JsonIndex>) -> Docs {
    let (low, high) = tag_range(DOCUMENT);
    Box::new(
        scan_of(Held(Arc::clone(index)), Bound::Included(&low), Bound::Excluded(&high), Direction::Forward).map(|e| document_of(&e?.0)),
    )
}

/// The documents `need` finds within `range`, in order. An AND gives its
/// rarest part's, each looked up in the rest. An OR gives its parts'
/// merged.
fn drive(index: &Arc<JsonIndex>, need: &Need, range: &DocRange) -> Docs {
    match need {
        Need::Every => hashed(index, range),
        Need::Term(term) => postings(index, term, range),
        Need::Or(parts) => Box::new(Union::of(parts.iter().map(|p| drive(index, p, range)).collect())),
        Need::And(parts) => {
            let rarest =
                (0..parts.len()).min_by_key(|&at| parts.get(at).and_then(|p| estimate(index, p).ok().flatten()).unwrap_or(u64::MAX));
            let Some((driver, rest)) = rarest.and_then(|at| Some((parts.get(at)?.clone(), without(parts, at)))) else {
                return hashed(index, range);
            };
            let held = Arc::clone(index);
            Box::new(drive(index, &driver, range).filter_map(move |doc| match doc {
                Ok(doc) => match rest.iter().try_fold(true, |all, p| Ok::<bool, SqlError>(all && holds(&held, p, &doc)?)) {
                    Ok(true) => Some(Ok(doc)),
                    Ok(false) => None,
                    Err(e) => Some(Err(e)),
                },
                Err(e) => Some(Err(e)),
            }))
        }
    }
}

/// `parts` but the one at `at`.
fn without(parts: &[Need], at: usize) -> Vec<Need> {
    parts.iter().enumerate().filter(|(i, _)| *i != at).map(|(_, p)| p.clone()).collect()
}

/// Whether `doc` posts what `need` asks.
///
/// # Errors
///
/// The tree's.
fn holds(index: &JsonIndex, need: &Need, doc: &Doc) -> Result<bool> {
    match need {
        Need::Every => Ok(true),
        Need::Term(term) => Ok(index.tree.get(&posting_key(term, doc))?.is_some()),
        Need::And(parts) => {
            for p in parts {
                if !holds(index, p, doc)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        Need::Or(parts) => {
            for p in parts {
                if holds(index, p, doc)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
    }
}

/// The documents `need` may find, by the counts of its terms. An AND
/// takes its rarest part's and an OR its parts' together. Every document
/// has no count known.
///
/// # Errors
///
/// The tree's.
pub(super) fn estimate(index: &JsonIndex, need: &Need) -> Result<Option<u64>> {
    Ok(match need {
        Need::Every => None,
        Need::Term(term) => Some(count(index, term)?),
        Need::And(parts) => {
            let mut least: Option<u64> = None;
            for p in parts {
                if let Some(n) = estimate(index, p)? {
                    least = Some(least.map_or(n, |l| l.min(n)));
                }
            }
            least
        }
        Need::Or(parts) => {
            let mut sum = 0_u64;
            for p in parts {
                let Some(n) = estimate(index, p)? else { return Ok(None) };
                sum = sum.saturating_add(n);
            }
            Some(sum)
        }
    })
}

/// The documents posting `term`.
///
/// # Errors
///
/// The tree's; SQLCODE -916 of a count not of the layout.
pub(super) fn count(index: &JsonIndex, term: &Term) -> Result<u64> {
    index.tree.get(&count_key(term))?.map_or(Ok(0), |v| count_of(&v))
}

/// The estimate of `probe`. A call's is its need's plus the documents the
/// index cannot read, which every probe finds.
pub(super) fn estimated(index: &JsonIndex, probe: &Probe) -> Option<usize> {
    let Probe::Predicate { predicate, value } = probe else { return None };
    let call = predicate.function.0.json_probe()?;
    let found = estimate(index, &need_of(&call, value, index.shape)).ok()??;
    let unread = count(index, &UNREAD).ok()?;
    usize::try_from(found.saturating_add(unread)).ok()
}

/// The rows with an entry of the document `key` projects to, each once.
pub(super) fn key_rows(index: &Arc<JsonIndex>, key: &crate::index::Key) -> RowIds {
    match hash_in(key) {
        Ok(Some(hash)) => Box::new(scan(index, hashed_range(&hash)).map(|entry| hashed_row(&entry?.0))),
        Ok(None) => Box::new(std::iter::empty()),
        Err(e) => Box::new(std::iter::once(Err(e))),
    }
}

/// `key_rows`, gathered.
///
/// # Errors
///
/// As reading them.
pub(super) fn rows_of(index: &JsonIndex, key: &crate::index::Key) -> Result<Vec<RowId>> {
    let Some(hash) = hash_in(key)? else { return Ok(Vec::new()) };
    let (low, high) = hashed_range(&hash);
    index.tree.scan(Bound::Included(&low), Bound::Included(&high), Direction::Forward).map(|entry| hashed_row(&entry?.0)).collect()
}

/// Whether `row` has the entry of the document `key`, by one look up of
/// its hashed key, kept by hash, then row id (`Index::holds`).
///
/// # Errors
///
/// As reading it.
pub(super) fn holds_row(index: &JsonIndex, key: &crate::index::Key, row: RowId) -> Result<bool> {
    let Some(hash) = hash_in(key)? else { return Ok(false) };
    crate::index::visited(1);
    Ok(index.tree.get(&hashed_key(&hash, row))?.is_some())
}

/// The documents of several streams, each in order, merged in order,
/// each once.
struct Union {
    heads: Vec<(Option<Doc>, Docs)>,
    failed: Option<SqlError>,
}

impl Union {
    /// The merge of `streams`.
    fn of(streams: Vec<Docs>) -> Union {
        let mut failed = None;
        let heads = streams
            .into_iter()
            .map(|mut s| {
                let head = match s.next().transpose() {
                    Ok(head) => head,
                    Err(e) => {
                        failed.get_or_insert(e);
                        None
                    }
                };
                (head, s)
            })
            .collect();
        Union { heads, failed }
    }
}

impl Iterator for Union {
    type Item = Result<Doc>;

    fn next(&mut self) -> Option<Result<Doc>> {
        if let Some(e) = self.failed.take() {
            self.heads.clear();
            return Some(Err(e));
        }
        let least = self.heads.iter().filter_map(|(head, _)| *head).min()?;
        for (head, stream) in &mut self.heads {
            if *head == Some(least) {
                match stream.next().transpose() {
                    Ok(next) => *head = next,
                    Err(e) => {
                        *head = None;
                        self.failed.get_or_insert(e);
                    }
                }
            }
        }
        Some(Ok(least))
    }
}
