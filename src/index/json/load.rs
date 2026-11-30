//! \[DESIGN\] A json index built whole (RULES.md D34, D31). Each entry's
//! document is read once and its keys sorted in a spill area
//! (`spill::sorted_records`), so no more of the index is held than an
//! area's bytes. The tree is loaded in key order (`BLinkTree::load`), as
//! inserting each would leave it. Keys alike, of versions of a row with
//! one document, are kept once, and a document's are counted. Each term's
//! count is written after its postings as they pass, where its key sorts.

use std::iter::Peekable;

use super::JsonIndex;
use super::document::Document;
use super::keys::{DOCUMENT, POSTING, count_key, count_value, doc, document_key, hashed_key, posting_key, versions_value};
use super::terms::{TERM_BYTES, Term};
use crate::error::Result;
use crate::index::{Key, LoadKind, Prepared, PreparedLoad, SortedLoad};
use crate::spill::row_bytes;
use crate::spill::{Area, Records, WorkAreas};
use crate::storage::RowId;

/// The keys of one entry, its document's, its hash's and its postings',
/// pushed onto `out`. None of a null document.
fn keys_of((key, row): (&Key, RowId), index: &JsonIndex, out: &mut Vec<Vec<u8>>) -> Result<()> {
    let Some(document) = Document::read(key, index.shape)? else { return Ok(()) };
    let at = doc(&document.hash, row);
    out.extend([document_key(row, &document.hash), hashed_key(&document.hash, row)]);
    out.extend(document.terms.iter().map(|term| posting_key(term, &at)));
    Ok(())
}

/// The term a posting's key is of, if it is one.
fn term_of(key: &[u8]) -> Option<Term> {
    let rest = key.strip_prefix(&[POSTING])?;
    rest.get(..TERM_BYTES).and_then(|t| t.try_into().ok())
}

/// The tree's entries of sorted keys. Each key comes once, a document's
/// with its count, and each term's count after its postings.
struct Entries {
    keys: Peekable<Records>,
    /// The term whose postings are being passed, and how many so far.
    term: Option<(Term, u64)>,
    /// A key read past a term's count, to give next.
    pending: Option<Vec<u8>>,
}

impl Iterator for Entries {
    type Item = Result<(Vec<u8>, Vec<u8>)>;

    fn next(&mut self) -> Option<Self::Item> {
        let key = match self.pending.take().map(Ok).or_else(|| self.keys.next()) {
            Some(Ok(key)) => Some(key),
            Some(Err(e)) => return Some(Err(e)),
            None => None,
        };
        let term = key.as_deref().and_then(term_of);
        if let Some((done, n)) = self.term.filter(|(t, _)| Some(*t) != term) {
            // Its count, before the key read, which comes next.
            self.term = None;
            let count = (count_key(&done), count_value(n));
            self.pending = key;
            return Some(Ok(count));
        }
        let key = key?;
        let mut alike = 1_u32;
        while self.keys.next_if(|next| next.as_ref().is_ok_and(|n| *n == key)).is_some() {
            alike = alike.saturating_add(1);
        }
        if let Some(t) = term {
            let n = self.term.map_or(0, |(_, n)| n);
            self.term = Some((t, n.saturating_add(1)));
        }
        let value = if key.first() == Some(&DOCUMENT) { versions_value(alike) } else { Vec::new() };
        Some(Ok((key, value)))
    }
}

/// \[DESIGN\] (RULES.md D1521) Its whole load cut at its sort.
impl SortedLoad for JsonIndex {
    fn records(&self, entry: (&Key, RowId), _work: (&WorkAreas, Area), out: &mut Vec<Vec<u8>>) -> Result<()> {
        keys_of(entry, self, out)
    }

    /// The tree is loaded of the sorted keys.
    fn load_sorted(&self, sorted: Records, _kind: LoadKind, _work: (&WorkAreas, Area)) -> Result<()> {
        self.tree.load(&mut Entries { keys: sorted.peekable(), term: None, pending: None })
    }
}

/// \[DESIGN\] (RULES.md D1528) Its add beside writers split in two. Its
/// document is read into its terms ahead, and posted in turn.
impl PreparedLoad for JsonIndex {
    fn prepare(&self, (key, row): (Key, RowId)) -> Result<Prepared> {
        let bytes = row_bytes(&key.0);
        Ok(Prepared::new((Document::read(&key, self.shape)?, row), bytes))
    }

    fn add_prepared(&self, prepared: Prepared) -> Result<()> {
        let (document, row) = prepared.work::<(Option<Document>, RowId)>()?;
        self.add_read(document, row)
    }
}
