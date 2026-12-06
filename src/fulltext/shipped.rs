//! \[DESIGN\] (RULES.md D1578) The ranking statistics a statement read of
//! one full-text index, as a part sent to another member of its replica
//! group carries them, so Rank's calls and its nearest read there weigh
//! each document as the asking node does.
//!
//! A member's own statistics are of its own copy, as far as it has
//! applied the log, which may be past the statement's snapshot. So the
//! asking node sends the totals it read, its ranking's name and options,
//! and the statistics of every term the part's patterns expand to in each
//! language of the index, by stem, wildcard and fuzzy lists. A term the
//! asking node's index held no document of is sent as of none, and so is
//! one it did not send, as a document the statement sees holds only terms
//! that index held.
//!
//! ```text
//! shipped: documents u64, average length f64, k1 f64, b f64,
//!          ranking (str), terms (count u32, each: term (str),
//!          documents u64, most u32), the terms ascending
//! ```
//!
//! A part of more than `MOST_TERMS` terms keeps its part home. Bytes that
//! hold more, terms not ascending, a weight not finite or negative, or a
//! ranking not built in are refused, so the member declines the part and
//! the asking node reads it (RULES.md D1519).

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::bytes::{Put, Reader};
use crate::error::Result;
use crate::fulltext::Language;
use crate::fulltext::rank::{Corpus, Statistics, TermStats, built_in, named};
use crate::fulltext::text::StopWords;
use crate::index::fulltext::MOST_TERM_BYTES;
use crate::spill::WORK_FLOOR;

/// \[DESIGN\] (RULES.md D3931) The most bytes a term's statistics take as
/// sent, its length (`u32`), its bytes, at most `MOST_TERM_BYTES`, its
/// documents (`u64`) and its most (`u32`).
const MOST_TERM_ENTRY: usize = size_of::<u32>() + MOST_TERM_BYTES + size_of::<u64>() + size_of::<u32>();

/// \[DESIGN\] (RULES.md D3931) The most terms a part's statistics of one
/// index hold, as many of the longest as `WORK_FLOOR` holds. A member
/// holds them in memory to rank by, unreserved, and `WORK_FLOOR` is what
/// anything apart from an operator holds so. A word of a pattern is one
/// term, so only a wildcard or fuzzy word matching more keeps a part
/// home.
pub const MOST_TERMS: usize = match WORK_FLOOR.checked_div(MOST_TERM_ENTRY) {
    Some(terms) => terms,
    None => 0,
};

/// \[DESIGN\] (RULES.md D1578) The statistics of one index a statement read,
/// sent with a part.
#[derive(Debug, Clone, PartialEq)]
pub struct Shipped {
    /// The totals and the ranking's options.
    pub corpus: Corpus,
    /// The ranking's name, a built-in one.
    pub ranking: String,
    /// Each term's statistics, by term.
    pub terms: BTreeMap<String, TermStats>,
}

impl Shipped {
    /// The statistics `statistics` gives of each of `terms`, with its
    /// totals and ranking. None if they are more than `MOST_TERMS`, or its
    /// ranking is not built in, which a member may not hold.
    ///
    /// # Errors
    ///
    /// As reading a term's statistics.
    pub fn of(statistics: &dyn Statistics, terms: impl IntoIterator<Item = String>) -> Result<Option<Shipped>> {
        if named(&built_in(), statistics.ranking()).is_none() {
            return Ok(None);
        }
        let mut held = BTreeMap::new();
        for term in terms {
            if held.len() >= MOST_TERMS && !held.contains_key(&term) {
                return Ok(None);
            }
            let found = statistics.term(&term)?;
            held.insert(term, found);
        }
        Ok(Some(Shipped { corpus: statistics.corpus(), ranking: statistics.ranking().to_owned(), terms: held }))
    }

    /// Writes it to `out`.
    pub fn put(&self, out: &mut Vec<u8>) {
        let Corpus { documents, average_length, k1, b } = self.corpus;
        out.put_u64(documents);
        for f in [average_length, k1, b] {
            out.put_u64(f.to_bits());
        }
        out.put_str(&self.ranking);
        out.put_u32(crate::bytes::count_of(self.terms.len()));
        for (term, stats) in &self.terms {
            out.put_str(term);
            out.put_u64(stats.documents);
            out.put_u32(stats.most);
        }
    }

    /// The statistics `r` holds next, as `put` wrote them.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if they are malformed: more than `MOST_TERMS` terms,
    /// terms not ascending, a weight not finite or negative, or a ranking
    /// not built in.
    pub fn read(r: &mut Reader<'_>) -> Result<Shipped> {
        let documents = r.u64()?;
        let mut weights = [0.0_f64; 3];
        for weight in &mut weights {
            *weight = f64::from_bits(r.u64()?);
            if !(weight.is_finite() && *weight >= 0.0_f64) {
                return Err(r.corrupt("a ranking's statistics hold a weight not finite or negative"));
            }
        }
        let [average_length, k1, b] = weights;
        let ranking = r.str()?;
        if named(&built_in(), &ranking).is_none() {
            return Err(r.corrupt(&format!("a ranking's statistics name {ranking}, no ranking built in")));
        }
        let count = usize::try_from(r.u32()?).unwrap_or(usize::MAX);
        if count > MOST_TERMS {
            return Err(r.corrupt(&format!("a ranking's statistics hold {count} terms, more than {MOST_TERMS}")));
        }
        let mut terms = BTreeMap::new();
        for _ in 0..count {
            let term = r.str()?;
            if terms.last_key_value().is_some_and(|(last, _)| *last >= term) {
                return Err(r.corrupt("a ranking's statistics hold terms not ascending"));
            }
            let stats = TermStats { documents: r.u64()?, most: r.u32()? };
            terms.insert(term, stats);
        }
        Ok(Shipped { corpus: Corpus { documents, average_length, k1, b }, ranking, terms })
    }
}

/// \[DESIGN\] (RULES.md D1578) A member's statistics of an index for a part
/// whose statement read `shipped`. The totals, the ranking and the terms
/// are those sent. The stop words, the length of a term and the language
/// are the index's definition, the same on every member, and are its own.
pub struct Frozen {
    /// The member's own statistics of the index.
    own: Arc<dyn Statistics>,
    /// The statement's.
    shipped: Arc<Shipped>,
}

impl Frozen {
    /// The statistics of `shipped`, of the index whose own are `own`.
    pub fn of(own: Arc<dyn Statistics>, shipped: Arc<Shipped>) -> Arc<dyn Statistics> {
        Arc::new(Frozen { own, shipped })
    }
}

impl Statistics for Frozen {
    fn corpus(&self) -> Corpus {
        self.shipped.corpus
    }
    fn ranking(&self) -> &str {
        &self.shipped.ranking
    }
    /// The term's statistics sent, or of no document if none were.
    fn term(&self, term: &str) -> Result<TermStats> {
        Ok(self.shipped.terms.get(term).copied().unwrap_or(TermStats { documents: 0, most: 0 }))
    }
    fn stop_words(&self) -> StopWords {
        self.own.stop_words()
    }
    fn most_term(&self) -> usize {
        self.own.most_term()
    }
    fn language(&self) -> Option<Language> {
        self.own.language()
    }
}

// Unit tests of the statistics written and read back, and of the bytes
// refused (RULES.md R-TEST-1, R-TEST-2).
#[cfg(test)]
mod tests;
