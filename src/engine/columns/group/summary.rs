//! \[DESIGN\] What a table holds in memory of each of its frozen row
//! groups (RULES.md D31). It holds the group's range of row ids, its rows,
//! the columns its rows are sorted by, the columns it keeps Bloom filters
//! of, the columns named for sketches, and of each column its nulls and
//! its least and greatest values. So a scan passes over a group no
//! condition may match without reading its header, which is read only as
//! it is needed (`columns/cache.rs`).

use std::mem::size_of;

use super::super::fsst::Symbols;
use super::{Group, Part, Run, Zone, bounds_of};
use crate::disk::pager::PageId;
use crate::error::Result;
use crate::spill::heap_bytes;
use crate::storage::{Conjunct, Conjunction, RowId};
use crate::value::Value;

/// \[DESIGN\] A frozen row group, as a table holds it in memory.
#[derive(Debug, Clone)]
pub struct Summary {
    /// The first page of its header.
    pub header: PageId,
    /// Its least row id.
    pub first: RowId,
    /// Its greatest row id.
    pub last: RowId,
    /// How many rows it holds.
    pub rows: u32,
    /// The places of the columns its rows are sorted by.
    pub order: Vec<usize>,
    /// The places of the columns it keeps Bloom filters of.
    pub blooms: Vec<usize>,
    /// The places of the columns COLUMNSTORE.SKETCH named as it was
    /// written (`Group::sketched`).
    pub sketched: Vec<usize>,
    /// Whether it is of the hybrid layout (`Group::pax`).
    pub pax: bool,
    /// Of each column, its nulls and its least and greatest values.
    pub columns: Vec<Overall>,
    /// The extent of a segment it is, if a load wrote it so (RULES.md
    /// D1146). If not, it is on pages of its table's file.
    pub extent: Option<Placed>,
}

/// \[DESIGN\] Where a group written as an extent is (RULES.md D1146).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placed {
    /// Its segment's number.
    pub segment: u64,
    /// Where the extent starts in it.
    pub base: u64,
    /// The extent's bytes.
    pub length: u64,
}

/// Of a column of a group, its nulls, and its least and greatest values
/// that are not null, if any.
#[derive(Debug, Clone)]
pub struct Overall {
    /// How many of its values are null.
    pub nulls: u32,
    /// Its least and greatest values that are not null, if any.
    pub bounds: Option<(Value, Value)>,
}

impl Summary {
    /// What a table holds in memory of `group`, whose header begins at
    /// `header`.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if its header was read without a column's chunks.
    pub fn of(group: &Group, header: PageId) -> Result<Summary> {
        let mut columns = Vec::with_capacity(group.columns.len());
        for c in 0..group.columns.len() {
            let zones = group.zones(c)?.unwrap_or_default();
            let ends: Vec<Value> = zones.iter().filter_map(|z| z.bounds.clone()).flat_map(|(least, greatest)| [least, greatest]).collect();
            columns.push(Overall { nulls: zones.iter().map(|z| z.nulls).fold(0, u32::saturating_add), bounds: bounds_of(&ends).0 });
        }
        Ok(Summary {
            header,
            first: group.first,
            last: group.last,
            rows: group.rows,
            order: group.order.clone(),
            blooms: group.blooms()?,
            sketched: group.sketched.clone(),
            pax: group.pax,
            columns,
            extent: None,
        })
    }

    /// Whether a row of it may match every one of `conditions`, each of one
    /// column judged by that column's nulls and bounds. Every row may if
    /// there are none.
    pub fn may_match(&self, conditions: Option<&Conjunction>) -> bool {
        conditions.is_none_or(|c| c.conjuncts().iter().all(|condition| self.may_match_one(condition)))
    }

    fn may_match_one(&self, condition: &Conjunct) -> bool {
        let columns = condition.columns();
        let [column] = columns.as_slice() else { return true };
        let Some(overall) = self.columns.get(*column) else { return true };
        match condition {
            Conjunct::Null { not: false, .. } => overall.nulls > 0,
            Conjunct::Null { not: true, .. } => overall.nulls < self.rows,
            Conjunct::Condition(_)
            | Conjunct::In { .. }
            | Conjunct::NotIn { .. }
            | Conjunct::Any(_)
            | Conjunct::Dynamic { .. }
            | Conjunct::Spans { .. }
            | Conjunct::Among { .. }
            | Conjunct::Unpadded { .. }
            | Conjunct::Paired { .. }
            | Conjunct::Like { .. } => {
                let mut bounds: Vec<Option<(Value, Value)>> = vec![None; column.saturating_add(1)];
                if let Some(b) = bounds.get_mut(*column) {
                    b.clone_from(&overall.bounds);
                }
                condition.may_match(&bounds)
            }
        }
    }
}

/// The bytes of `bounds`, as held.
fn bounds_bytes(bounds: Option<&(Value, Value)>) -> usize {
    bounds.map_or(0, |(least, greatest)| heap_bytes(least).saturating_add(heap_bytes(greatest)))
}

/// The bytes of `zones` and of their parts, as held.
fn zones_bytes<'z>(zones: impl Iterator<Item = &'z Zone>) -> usize {
    zones.fold(0_usize, |sum, z| {
        let parts = z
            .parts
            .iter()
            .fold(0_usize, |held, p: &Part| held.saturating_add(size_of::<Part>()).saturating_add(bounds_bytes(p.bounds.as_ref())));
        sum.saturating_add(size_of::<Zone>()).saturating_add(bounds_bytes(z.bounds.as_ref())).saturating_add(parts)
    })
}

impl Group {
    /// \[DESIGN\] About the bytes it takes in memory. They are its
    /// structures, its bounds' and imprint edges' values, and its tables of
    /// symbols, of the columns its header was read for. A column's lengths
    /// lane counts as its chunks do.
    pub fn bytes(&self) -> usize {
        let zones = zones_bytes(self.columns.iter().flatten().flatten());
        let lanes = zones_bytes(self.lanes.iter().flatten().flatten());
        let edges = self
            .edges
            .iter()
            .flatten()
            .fold(0_usize, |sum, v: &Value| sum.saturating_add(size_of::<Value>()).saturating_add(heap_bytes(v)));
        let runs = self.ids.len().saturating_add(self.by_id.len()).saturating_mul(size_of::<Run>());
        let keys = self.keys.len().saturating_mul(size_of::<RowId>());
        let sketches: usize = self.sketches.iter().map(super::super::sketch::Edges::bytes).sum();
        // [DESIGN] RULES.md D1342, D3855. A table of symbols is counted once, though each chunk of its block points at it.
        let tables =
            (0..self.columns.len()).map(|c| self.tables(c).len()).fold(0, usize::saturating_add).saturating_mul(size_of::<Symbols>());
        let held = [zones, lanes, edges, runs, keys, sketches, tables].into_iter().fold(0, usize::saturating_add);
        size_of::<Group>().saturating_add(held)
    }
}
