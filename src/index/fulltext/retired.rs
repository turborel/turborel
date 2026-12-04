//! \[DESIGN\] The documents a full-text index holds for versions a write
//! replaced or deleted (RULES.md D3082). An engine keeping versions keeps
//! a replaced version's entries for the readers that still see it, until
//! the version is collected. A document counted until then would change
//! Rank's statistics at whatever moment collection came, so one statement
//! and another, or one member and another, would weigh by different
//! counts. So the write that retires a version retires its entry here, and
//! the statistics leave out each document all of whose counts are
//! retired, its length and its terms with it. Collecting the version takes
//! a retired count first, and the last count of a document wholly retired
//! takes it out of the index's statistics and out of what is left out
//! here at once, so neither changes what a reader sees. An add of a count
//! to a document wholly retired counts it again.
//!
//! Each document's retired counts change under its row's stripe lock, as
//! its counts do, so one only changes as its own writes and collection do.
//! What is left out, together, changes under this module's lock, as do the
//! statistics' counts of a document wholly retired that is taken out. A
//! reader takes the lock, so it never sees one done without the other.
//! What it holds is in memory alone, as a database opened again holds
//! none of the versions it kept. A version the checkpoint it opened from
//! left awaiting collection is counted until it is collected.

use std::collections::HashMap;

use super::FullTextIndex;
use super::document::{hash_of, single};
use super::keys::{Doc, DocumentValue, TermStatistics, Totals, document_key};
use super::postings::{Event, Read};
use super::write::Step;
use crate::error::Result;
use crate::index::Key;
use crate::storage::RowId;
use crate::sync::lock_builtin;

/// What a full-text index leaves out of its statistics.
#[derive(Default)]
pub(super) struct Retired {
    /// The retired counts of each document holding any.
    docs: HashMap<Doc, u32>,
    /// The documents wholly retired, and their lengths summed.
    totals: Totals,
    /// The documents wholly retired holding each term.
    terms: HashMap<Vec<u8>, u64>,
}

impl Retired {
    /// The retired counts of `doc`.
    pub(super) fn of(&self, doc: Doc) -> u32 {
        self.docs.get(&doc).copied().unwrap_or(0)
    }

    /// Sets the retired counts of `doc` to `count`.
    fn set(&mut self, doc: Doc, count: u32) {
        if count == 0 {
            self.docs.remove(&doc);
        } else {
            self.docs.insert(doc, count);
        }
    }

    /// Changes what is left out by a document of `length` words, by `step`.
    pub(super) fn total(&mut self, step: Step, length: u32) {
        let totals = &mut self.totals;
        match step {
            Step::Up => {
                totals.documents = totals.documents.saturating_add(1);
                totals.length = totals.length.saturating_add(u64::from(length));
            }
            Step::Down => {
                totals.documents = totals.documents.saturating_sub(1);
                totals.length = totals.length.saturating_sub(u64::from(length));
            }
        }
    }

    /// Changes the documents left out holding `term` by one, by `step`.
    pub(super) fn term(&mut self, term: &[u8], step: Step) {
        let held = self.terms.get(term).copied().unwrap_or(0);
        let now = match step {
            Step::Up => held.saturating_add(1),
            Step::Down => held.saturating_sub(1),
        };
        if now == 0 {
            self.terms.remove(term);
        } else {
            self.terms.insert(term.to_vec(), now);
        }
    }

    /// `totals` with what is left out taken from them.
    pub(super) fn left_of_totals(&self, totals: Totals) -> Totals {
        Totals {
            documents: totals.documents.saturating_sub(self.totals.documents),
            length: totals.length.saturating_sub(self.totals.length),
        }
    }

    /// `statistics`, those of `term`, with the documents left out taken
    /// from them.
    pub(super) fn left_of_term(&self, term: &[u8], statistics: TermStatistics) -> TermStatistics {
        let out = self.terms.get(term).copied().unwrap_or(0);
        TermStatistics { documents: statistics.documents.saturating_sub(out), ..statistics }
    }
}

impl FullTextIndex {
    /// `Index::retire`. It retires one count of `key`'s document in `row`,
    /// or with `retiring` false puts one back, and gives whether it changed
    /// one. A document none of whose counts are left is not retired.
    ///
    /// # Errors
    ///
    /// As reading the document; the tree's.
    pub(super) fn retire_entry(&self, key: &Key, row: RowId, retiring: bool) -> Result<bool> {
        let value = single(key)?;
        let Some(hash) = hash_of(value, &self.reading)? else { return Ok(false) };
        let doc = Doc { row, hash };
        // Only a document wholly retired, or no longer, needs a read. One
        // that became so since is read, and tried again.
        let read = if self.turns(doc, retiring)? { Some(self.prepared(value)?) } else { None };
        if let Some(changed) = self.retire_held(doc, retiring, read)? {
            return Ok(changed);
        }
        let again = self.prepared(value)?;
        Ok(self.retire_held(doc, retiring, Some(again))?.unwrap_or(false))
    }

    /// Whether `doc` would become wholly retired, or no longer, if one of
    /// its counts were retired, or put back if not `retiring`.
    fn turns(&self, doc: Doc, retiring: bool) -> Result<bool> {
        let Some(found) = self.tree.get(&document_key(doc))?.map(|old| DocumentValue::decode(&old, doc.row)).transpose()? else {
            return Ok(false);
        };
        let retired = lock_builtin(&self.retired).of(doc);
        Ok(if retiring { retired.saturating_add(1) == found.count } else { retired == found.count })
    }

    /// `retire_entry` under the row lock, of `read`, the document if it was
    /// read. None, having changed nothing, if it would turn the document
    /// wholly retired or back and the document was not read.
    ///
    /// # Errors
    ///
    /// As reading the document's runs; the tree's.
    fn retire_held(&self, doc: Doc, retiring: bool, read: Option<Read>) -> Result<Option<bool>> {
        let _row = self.row_lock(doc.row)?;
        let Some(found) = self.tree.get(&document_key(doc))?.map(|old| DocumentValue::decode(&old, doc.row)).transpose()? else {
            return Ok(Some(false));
        };
        let mut held = lock_builtin(&self.retired);
        let retired = held.of(doc);
        let (now, turned, step) = if retiring {
            if retired >= found.count {
                return Ok(Some(false));
            }
            (retired.saturating_add(1), retired.saturating_add(1) == found.count, Step::Up)
        } else {
            if retired == 0 {
                return Ok(Some(false));
            }
            (retired.saturating_sub(1), retired == found.count, Step::Down)
        };
        if turned {
            let Some(read) = read else { return Ok(None) };
            self.left_out(&mut held, read, step)?;
        }
        held.set(doc, now);
        Ok(Some(true))
    }

    /// Changes what `held` leaves out by the document `read`, by `step`.
    ///
    /// # Errors
    ///
    /// As reading the document's runs.
    pub(super) fn left_out(&self, held: &mut Retired, read: Read, step: Step) -> Result<()> {
        held.total(step, read.length);
        for event in self.runs(read) {
            match event? {
                Event::End(term, ..) => held.term(&term, step),
                Event::Overflow(..) => {}
            }
        }
        Ok(())
    }

    /// Of `doc`, a count of which a remove takes, its retired counts as the
    /// remove leaves them, and whether it was wholly retired, so the
    /// statistics leave it out no more once it is taken out. A remove takes
    /// a retired count first, as collection takes a version a write retired.
    pub(super) fn collected(held: &mut Retired, doc: Doc, count: u32) -> bool {
        let retired = held.of(doc);
        held.set(doc, retired.saturating_sub(1));
        retired != 0 && retired == count
    }
}
