//! \[DESIGN\] (RULES.md D1584) A hybrid index's text part, as the rows
//! give it its entries. Its vector part's links are logged, so a copy
//! following, recovery and a restore take them from the log, and its text
//! part from the rows they replay, as any index's. This is the index they
//! mend or fill for it: a key of the hybrid index's two columns is entered
//! in the text part alone.

use std::sync::Arc;

use super::index::{single, split};
use crate::error::Result;
use crate::index::{Entries, Index, Key, KeyOrder, Probe};
use crate::spill::{Area, WorkAreas};
use crate::storage::RowId;

/// The text part `text` of a hybrid index.
pub(super) struct TextPart(pub(super) Arc<dyn Index>);

impl Index for TextPart {
    fn insert(&self, key: Key, row: RowId) -> Result<()> {
        let (text, _) = split(&key)?;
        single(text).map_or(Ok(()), |t| self.0.insert(t, row))
    }
    fn remove(&self, key: &Key, row: RowId) -> Result<()> {
        let (text, _) = split(key)?;
        single(text).map_or(Ok(()), |t| self.0.remove(&t, row))
    }
    fn rows(&self, key: &Key) -> Result<Vec<RowId>> {
        let (text, _) = split(key)?;
        single(text).map_or(Ok(Vec::new()), |t| self.0.rows(&t))
    }
    /// As its text index's (RULES.md D2750).
    fn holds_one(&self) -> bool {
        self.0.holds_one()
    }
    /// Of a key, asked of its text index, one look up as recovery mends
    /// it (RULES.md D1497).
    fn holds(&self, key: &Key, row: RowId) -> Result<bool> {
        let (text, _) = split(key)?;
        single(text).map_or(Ok(false), |t| self.0.holds(&t, row))
    }
    fn estimate(&self, probe: &Probe) -> Option<usize> {
        self.0.estimate(probe)
    }
    fn search(self: Arc<Self>, probe: &Probe, order: KeyOrder) -> Entries {
        Arc::clone(&self.0).search(probe, order)
    }
    fn load(&self, entries: &mut dyn Iterator<Item = Result<(Key, RowId)>>, work: (&WorkAreas, Area)) -> Result<()> {
        let mut texts = entries.filter_map(|entry| {
            let pair = entry.and_then(|(key, row)| Ok(single(split(&key)?.0).map(|t| (t, row))));
            pair.transpose()
        });
        self.0.load(&mut texts, work)
    }
}
