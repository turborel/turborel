//! \[EXTENSION\] An index of the hybrid method, a full-text part of its
//! first column and a vector part of its second (vector_standard
//! §11.1).
//!
//! Its key is the two columns, and it holds keys with a null
//! (`IndexDesc::nulls`). Each part holds its own column's value, a null
//! in neither, so a document without an embedding is still found by its
//! words. A change goes to both parts, the first taken back if the
//! second fails, so a failure leaves none (RULES.md D19).
//!
//! Its keys are projected (D85) to one constant key. The parts project
//! their keys each its own way, and a search of one part cannot know the
//! other's key of a row, so a reader takes each row as it sees it, and
//! the executor measures every candidate again on it. A nearest read of
//! the text part, a score of its column, is the part's certified one
//! (D87). An approximate read of the vector part, a distance of its
//! column, is the part's approximate one (D94, D100). Each is asked by the
//! position of its column in the key.

use std::collections::HashSet;
use std::sync::Arc;

use crate::engine::ivf::{Rounded, Widened};
use crate::error::{Code, Result, SqlError};
use crate::fulltext::rank::Statistics;
use crate::fulltext::shipped::Shipped;
use crate::index::vector::column::entry_key;
use crate::index::{
    Approximation, Entries, Index, Key, KeyOrder, KeyProjection, NearestQuery, NearestRounds, NeighbourEntries, Probe, Ranked, RowFilter,
    RowIds, Walk,
};
use crate::memory::MemoryBudget;
use crate::spill::{Area, WorkAreas};
use crate::storage::{RowId, Tally};
use crate::value::Value;

/// The position in the key of the text column.
pub(super) const TEXT: usize = 0;
/// The position in the key of the vector column.
pub(super) const VECTOR: usize = 1;

/// \[DESIGN\] (RULES.md D1570, D1582) Whether a hybrid index cuts a probe
/// of `probe`'s kind, a call of its text that its full-text part cuts. Its
/// every entry is its two parts' rows, whose orders differ, so it stays
/// whole. It is of the probe alone, as EXPLAIN shows the cut before the
/// read (`index::scan_cut_order`).
pub(in crate::index) fn cut_probe(probe: &Probe) -> bool {
    let Probe::Predicate { predicate, .. } = probe else { return false };
    predicate.column == TEXT && crate::index::fulltext::cut_probe(probe)
}

fn malformed() -> SqlError {
    SqlError::new(Code::Api, "[DESIGN] a hybrid index's key is a text and a vector")
}

/// Projects every key to one (D85).
struct Projection;

impl KeyProjection for Projection {
    fn project(&self, key: &Key) -> Result<Key> {
        if key.0.len() == 2 { Ok(entry_key()) } else { Err(malformed()) }
    }
}

/// The values of the text and the vector of `key`.
pub(super) fn split(key: &Key) -> Result<(&Value, &Value)> {
    let [text, vector] = key.0.as_slice() else { return Err(malformed()) };
    Ok((text, vector))
}

/// `value` as a part's key, unless it is null.
pub(super) fn single(value: &Value) -> Option<Key> {
    (!value.is_null()).then(|| Key(vec![value.clone()]))
}

/// The entries of `found`, each of the projected key.
fn rekeyed(found: NeighbourEntries) -> NeighbourEntries {
    let key = entry_key();
    Box::new(found.map(move |entry| entry.map(|(distance, _, row)| (distance, key.clone(), row))))
}

/// A query's filter, asked of a part's candidate as of the projected key.
struct Rekeyed<'f>(&'f mut dyn RowFilter, Key);

impl RowFilter for Rekeyed<'_> {
    fn admits(&mut self, _key: &Key, row: RowId) -> Result<bool> {
        self.0.admits(&self.1, row)
    }
}

/// \[DESIGN\] (RULES.md D1580) A hybrid index's search of its embedding in
/// rounds, its vector part's, the filter asked and the candidates given of
/// the projected key. Its text is searched in no rounds.
struct PartRounds(Arc<dyn NearestRounds>);

impl NearestRounds for PartRounds {
    fn round_part(&self, query: &NearestQuery, filter: Option<&mut dyn RowFilter>, part: (&[Vec<u8>], usize)) -> Result<Option<Rounded>> {
        if query.column != VECTOR {
            return Ok(None);
        }
        let mut rekeyed_filter = filter.map(|f| Rekeyed(f, entry_key()));
        let asked = rekeyed_filter.as_mut().map(|f| -> &mut dyn RowFilter { f });
        self.0.round_part(&HybridIndex::of_part(query), asked, part)
    }
    fn widened(&self, query: &NearestQuery, tallies: &[Tally]) -> Result<Option<Widened>> {
        if query.column != VECTOR {
            return Ok(None);
        }
        self.0.widened(&HybridIndex::of_part(query), tallies)
    }
    fn entries(self: Arc<Self>, found: Vec<(f32, u64)>, budget: &Arc<MemoryBudget>) -> Option<NeighbourEntries> {
        Arc::clone(&self.0).entries(found, budget).map(rekeyed)
    }
}

/// \[EXTENSION\] An index of the hybrid method.
pub(crate) struct HybridIndex {
    text: Arc<dyn Index>,
    /// The text part as the index taking rows alone, made once, so it is
    /// the same index each time it is asked for (`unlogged_part`).
    rows: Arc<dyn Index>,
    vector: Arc<dyn Index>,
    projection: Arc<dyn KeyProjection>,
}

/// The rows of `found`, a part's entries, each once, of the projected key.
fn once_each(found: Entries) -> Entries {
    let mut given = HashSet::new();
    let rows = found.map(|entry| entry.map(|(_, row)| row));
    let once = rows.filter(move |row| match row {
        Ok(row) => given.insert(*row),
        Err(_) => true,
    });
    Box::new(once.map(|row| row.map(|row| (entry_key(), row))))
}

impl HybridIndex {
    /// The index of parts `text` and `vector`.
    pub(super) fn new(text: Box<dyn Index>, vector: Box<dyn Index>) -> HybridIndex {
        let text: Arc<dyn Index> = Arc::from(text);
        let rows = Arc::new(super::text_part::TextPart(Arc::clone(&text)));
        HybridIndex { text, rows, vector: Arc::from(vector), projection: Arc::new(Projection) }
    }

    /// `query` as its part of `query.column` asks it, of that part's one
    /// column.
    fn of_part(query: &NearestQuery) -> NearestQuery {
        NearestQuery { column: 0, ..query.clone() }
    }

    /// Every row of a part's entries not in `seen`, once each, added to it.
    fn rows_of(part: &Arc<dyn Index>, seen: &mut HashSet<RowId>) -> Result<Vec<RowId>> {
        let mut rows = Vec::new();
        for entry in Arc::clone(part).search(&Probe::All, KeyOrder::Ascending) {
            let (_, row) = entry?;
            if seen.insert(row) {
                rows.push(row);
            }
        }
        Ok(rows)
    }

    /// Every row either part holds, each once.
    fn every_row(&self) -> Result<Vec<RowId>> {
        let mut seen = HashSet::new();
        let mut rows = Self::rows_of(&self.text, &mut seen)?;
        rows.extend(Self::rows_of(&self.vector, &mut seen)?);
        Ok(rows)
    }
}

impl Ranked for HybridIndex {
    fn ranking_statistics(self: Arc<Self>) -> Result<Option<Arc<dyn Statistics>>> {
        Arc::clone(&self.text).ranking_statistics()
    }
    fn shipped_statistics(self: Arc<Self>, patterns: &[Value], statistics: &dyn Statistics) -> Result<Option<Shipped>> {
        Arc::clone(&self.text).shipped_statistics(patterns, statistics)
    }
}

impl Index for HybridIndex {
    fn nearest(self: Arc<Self>, query: &NearestQuery, budget: &Arc<MemoryBudget>) -> Result<Option<NeighbourEntries>> {
        if query.column != TEXT {
            return Ok(None);
        }
        Ok(Arc::clone(&self.text).nearest(&Self::of_part(query), budget)?.map(rekeyed))
    }
    fn approximate(
        self: Arc<Self>,
        query: &NearestQuery,
        budget: &Arc<MemoryBudget>,
        filter: Option<&mut dyn RowFilter>,
    ) -> Result<Option<NeighbourEntries>> {
        let part = if query.column == VECTOR { &self.vector } else { &self.text };
        let mut rekeyed_filter = filter.map(|f| Rekeyed(f, entry_key()));
        let asked = rekeyed_filter.as_mut().map(|f| -> &mut dyn RowFilter { f });
        Ok(Arc::clone(part).approximate(&Self::of_part(query), budget, asked)?.map(rekeyed))
    }
    /// \[DESIGN\] (RULES.md D1582) Cut as its part of the column asked
    /// cuts its own search, so each part is that part's.
    fn nearest_cuts(&self, query: &NearestQuery, most: usize) -> Option<Vec<Vec<u8>>> {
        let part = if query.column == VECTOR { &self.vector } else { &self.text };
        part.nearest_cuts(&Self::of_part(query), most)
    }
    fn nearest_part(
        self: Arc<Self>,
        query: &NearestQuery,
        budget: &Arc<MemoryBudget>,
        filter: Option<&mut dyn RowFilter>,
        cut: (&[Vec<u8>], usize),
    ) -> Result<Option<NeighbourEntries>> {
        let part = if query.column == VECTOR { &self.vector } else { &self.text };
        let mut rekeyed_filter = filter.map(|f| Rekeyed(f, entry_key()));
        let asked = rekeyed_filter.as_mut().map(|f| -> &mut dyn RowFilter { f });
        Ok(Arc::clone(part).nearest_part(&Self::of_part(query), budget, asked, cut)?.map(rekeyed))
    }
    // Its vector part's whole walk, of its embedding (RULES.md D1584).
    fn nearest_walk(&self, column: usize, approximation: &Approximation) -> Option<Walk> {
        (column == VECTOR).then(|| self.vector.nearest_walk(0, approximation)).flatten()
    }
    fn nearest_holds(&self, column: usize, cuts: &[Vec<u8>]) -> bool {
        let part = if column == VECTOR { &self.vector } else { &self.text };
        part.nearest_holds(0, cuts)
    }
    // Its vector part's first round, of its embedding (RULES.md D1580).
    fn nearest_round(&self, column: usize, approximation: &Approximation) -> Option<crate::index::Round> {
        (column == VECTOR).then(|| self.vector.nearest_round(0, approximation)).flatten()
    }
    /// \[DESIGN\] (RULES.md D1580, D1582) Of its embedding, its vector
    /// part's rounds, as that part searches them.
    fn nearest_rounds(self: Arc<Self>, query: &NearestQuery) -> Option<Arc<dyn NearestRounds>> {
        if query.column != VECTOR {
            return None;
        }
        let part = Arc::clone(&self.vector).nearest_rounds(&Self::of_part(query))?;
        Some(Arc::new(PartRounds(part)))
    }
    /// Its text's statistics, as Rank weighs by them.
    fn ranked(self: Arc<Self>) -> Option<Arc<dyn Ranked>> {
        Some(self)
    }
    fn key_projection(&self) -> Option<Arc<dyn KeyProjection>> {
        Some(Arc::clone(&self.projection))
    }
    fn insert(&self, key: Key, row: RowId) -> Result<()> {
        let (text, vector) = split(&key)?;
        let text = single(text);
        if let Some(t) = &text {
            self.text.insert(t.clone(), row)?;
        }
        let Some(v) = single(vector) else { return Ok(()) };
        let Err(error) = self.vector.insert(v, row) else { return Ok(()) };
        if let Some(t) = &text {
            // The text part's entry is taken back, so the failed insert
            // leaves none. The insert's error is the one the statement
            // gives, so a failure here is not reported.
            let _ = self.text.remove(t, row);
        }
        Err(error)
    }
    fn insert_alone(&self, key: Key, row: RowId) -> Result<bool> {
        self.insert(key, row)?;
        // No UNIQUE index of this method is made.
        Ok(false)
    }
    fn load(&self, entries: &mut dyn Iterator<Item = Result<(Key, RowId)>>, work: (&WorkAreas, Area)) -> Result<()> {
        // The vector part is filled one insert at a time as the text
        // part's load reads its keys, so the entries are read once.
        let mut texts = entries.filter_map(|entry| {
            let pair = entry.and_then(|(key, row)| {
                let (text, vector) = split(&key)?;
                if let Some(v) = single(vector) {
                    self.vector.insert(v, row)?;
                }
                Ok(single(text).map(|t| (t, row)))
            });
            pair.transpose()
        });
        self.text.load(&mut texts, work)
    }
    fn remove(&self, key: &Key, row: RowId) -> Result<()> {
        let (text, vector) = split(key)?;
        let text = single(text);
        if let Some(t) = &text {
            self.text.remove(t, row)?;
        }
        let Some(v) = single(vector) else { return Ok(()) };
        let Err(error) = self.vector.remove(&v, row) else { return Ok(()) };
        if let Some(t) = text {
            // As in `insert`, the text part's entry is put back.
            let _ = self.text.insert(t, row);
        }
        Err(error)
    }
    /// Of a key, the rows of its text, or of its vector if its text is
    /// null. Of the projected key, every row.
    fn rows(&self, key: &Key) -> Result<Vec<RowId>> {
        if key.0.len() != 2 {
            return self.every_row();
        }
        let (text, vector) = split(key)?;
        match (single(text), single(vector)) {
            (Some(t), None | Some(_)) => self.text.rows(&t),
            (None, Some(v)) => self.vector.rows(&v),
            (None, None) => Ok(Vec::new()),
        }
    }
    /// Its text's or its vector's look up, each of one entry, of a whole key.
    fn holds_one(&self) -> bool {
        true
    }
    /// Of a key, asked of its text's index, or of its vector's if its text
    /// is null, as `rows` reads them.
    fn holds(&self, key: &Key, row: RowId) -> Result<bool> {
        if key.0.len() != 2 {
            return Ok(self.every_row()?.contains(&row));
        }
        let (text, vector) = split(key)?;
        match (single(text), single(vector)) {
            (Some(t), None | Some(_)) => self.text.holds(&t, row),
            (None, Some(v)) => self.vector.holds(&v, row),
            (None, None) => Ok(false),
        }
    }
    fn key_rows(self: Arc<Self>, key: &Key) -> RowIds {
        match self.rows(key) {
            Ok(found) => Box::new(found.into_iter().map(Ok)),
            Err(error) => Box::new(std::iter::once(Err(error))),
        }
    }
    fn estimate(&self, probe: &Probe) -> Option<usize> {
        match probe {
            Probe::All => self.text.estimate(probe).max(self.vector.estimate(probe)),
            Probe::Predicate { .. } => self.text.estimate(probe),
            Probe::Columns(_) | Probe::Compare { .. } | Probe::Prefix { .. } | Probe::Range { .. } | Probe::Xml(_) => None,
        }
    }
    fn distinct_keys(&self) -> Option<f64> {
        self.text.distinct_keys()
    }
    fn maintenance_due(&self) -> bool {
        self.text.maintenance_due() || self.vector.maintenance_due()
    }
    fn maintain(&self) -> Result<bool> {
        let text = self.text.maintain()?;
        Ok(self.vector.maintain()? || text)
    }
    // Its vector part's, which may train (RULES.md D1580, D1584).
    fn fingerprint(&self) -> Option<u64> {
        self.vector.fingerprint()
    }
    fn structure_seq(&self) -> Option<u64> {
        self.vector.structure_seq()
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn skew_fingerprint(&self, by: u64) {
        self.vector.skew_fingerprint(by);
    }
    fn trained(&self) -> Option<(u64, Vec<u8>)> {
        self.vector.trained()
    }
    fn logged(&self, generation: u64) {
        self.vector.logged(generation);
    }
    fn train_as(&self, state: &[u8]) -> Result<()> {
        self.vector.train_as(state)
    }
    fn follow(&self, following: bool) {
        self.vector.follow(following);
    }
    fn logs_structure(&self) -> bool {
        self.vector.logs_structure()
    }
    fn link_to(&self, sink: Option<Arc<dyn crate::engine::linked::LinkSink>>, whole: bool) -> Result<()> {
        self.vector.link_to(sink, whole)
    }
    fn apply_linked(&self, first: u64, deltas: &[u8]) -> Result<crate::engine::linked::Applied> {
        self.vector.apply_linked(first, deltas)
    }
    fn begin_run(&self) {
        self.vector.begin_run();
    }
    fn await_whole(&self) {
        self.vector.await_whole();
    }
    fn awaits_whole(&self) -> bool {
        self.vector.awaits_whole()
    }
    fn whole_run(&self) -> Option<bool> {
        self.vector.whole_run()
    }
    // Its text part takes the rows replayed, its vector part the log.
    fn unlogged_part(self: Arc<Self>) -> Option<Arc<dyn Index>> {
        self.vector.logs_structure().then(|| Arc::clone(&self.rows))
    }
    #[cfg(feature = "test-hooks")]
    fn scramble_structure(&self) {
        self.vector.scramble_structure();
    }
    fn carried(&self) -> Option<Vec<u8>> {
        self.vector.carried()
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn listed(&self) -> Result<Option<crate::index::Listed>> {
        self.vector.listed()
    }
    /// Every row once, of the projected key, for `Probe::All`. These are
    /// the rows of the text part, then those of the vector part not among
    /// them. A predicate of the text column, CONTAINS or TEXT_MATCHES,
    /// gives the text part's candidates (`HybridMethod::supports_predicate`),
    /// each row once, of the projected key.
    // Both parts' contents.
    #[cfg(any(test, feature = "test-hooks"))]
    fn contents(self: Arc<Self>) -> Result<crate::index::Contents> {
        let text = Arc::clone(&self.text).contents()?;
        Ok(text.and("vector", Arc::clone(&self.vector).contents()?))
    }
    fn search(self: Arc<Self>, probe: &Probe, order: KeyOrder) -> Entries {
        let refused = || SqlError::new(Code::Unsupported, "[EXTENSION] the hybrid index method answers no such search");
        let rows = match probe {
            Probe::All => self.every_row(),
            Probe::Predicate { predicate, .. } => {
                if predicate.column != TEXT {
                    return Box::new(std::iter::once(Err(refused())));
                }
                // A row's entries of two texts, as two of its versions
                // hold, are one pair of the projected key, which no reader's
                // recheck tells apart, so each row is given once (D85,
                // D443). The text part gives them in no order of row, so the
                // rows given are kept.
                return once_each(Arc::clone(&self.text).search(probe, order));
            }
            Probe::Columns(_) | Probe::Compare { .. } | Probe::Prefix { .. } | Probe::Range { .. } | Probe::Xml(_) => Err(refused()),
        };
        match rows {
            Ok(rows) => Box::new(rows.into_iter().map(|row| Ok((entry_key(), row)))),
            Err(error) => Box::new(std::iter::once(Err(error))),
        }
    }
    /// \[DESIGN\] (RULES.md D1582) A predicate of its text cut as the
    /// full-text part cuts it, at rows (RULES.md D1578), so all of a row's
    /// entries fall in one range. Every entry is its part's rows and the
    /// vector part's beside them, whose order no cut of one part keeps, so
    /// it stays whole.
    fn cuts(&self, probe: &Probe, most: usize) -> Option<Vec<Vec<u8>>> {
        if !cut_probe(probe) {
            return None;
        }
        self.text.cuts(probe, most)
    }
    fn ranges_at(self: Arc<Self>, probe: &Probe, cuts: &[Vec<u8>]) -> Option<Vec<Entries>> {
        if !cut_probe(probe) {
            return None;
        }
        let ranges = Arc::clone(&self.text).ranges_at(probe, cuts)?;
        Some(ranges.into_iter().map(once_each).collect())
    }
    fn locator(&self) -> Vec<u8> {
        super::options::locator(&self.text.locator(), &self.vector.locator())
    }
    fn discard(&self) {
        self.text.discard();
        self.vector.discard();
    }
    fn reside(&self, resident: bool) -> Result<()> {
        self.vector.reside(resident)
    }
    fn reconfigure(&self, on: (&crate::catalog::TableDesc, &crate::catalog::IndexDesc)) {
        let (text, vector) = super::options::parts(on.1);
        self.text.reconfigure((on.0, &text));
        self.vector.reconfigure((on.0, &vector));
    }
}
