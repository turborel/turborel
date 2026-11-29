//! \[DESIGN\] A frozen row group's row ids written and read (`group.rs`).
//! They are kept only if they are not every id from the first to the
//! last, in order, a page of them at a time. Their rows' positions by id
//! are kept too if they are not in increasing order. The header holds the
//! least id of each page a row is found by, so finding one reads one page.

use super::{BY_ID, Group, ID, Pages, Run, Seal, corrupt, count32};
use crate::disk::pager::PageId;
use crate::error::Result;
use crate::storage::RowId;

/// Runs of a group's ids or positions by id, and the least id of each.
pub(super) type Keyed = (Vec<Run>, Vec<RowId>);

/// Writes `ids`, if they are not every id from their first to their last,
/// in order. It gives the runs and their first ids.
pub(super) fn write_ids<S: Seal>(pages: &Pages<'_, S>, ids: &[RowId], written: &mut Vec<PageId>) -> Result<Keyed> {
    let (Some(&first), Some(&last)) = (ids.first(), ids.last()) else { return Ok((Vec::new(), Vec::new())) };
    if increasing(ids) && last.checked_sub(first).and_then(|span| span.checked_add(1)) == u64::try_from(ids.len()).ok() {
        return Ok((Vec::new(), Vec::new()));
    }
    let per_page = pages.capacity.checked_div(ID).unwrap_or(1).max(1);
    let (mut runs, mut keys) = (Vec::new(), Vec::new());
    for (n, chunk) in ids.chunks(per_page).enumerate() {
        let bytes: Vec<u8> = chunk.iter().flat_map(|id| id.to_le_bytes()).collect();
        let page = pages.put(&bytes, written)?;
        runs.push(Run::whole(count32(n.saturating_mul(per_page))?, count32(chunk.len())?, page));
        keys.push(chunk.first().copied().unwrap_or(first));
    }
    Ok((runs, keys))
}

/// Whether `ids` are in increasing order.
pub(super) fn increasing(ids: &[RowId]) -> bool {
    ids.windows(2).all(|w| w.first() < w.get(1))
}

/// Writes the positions of `ids` by id, if they are not in increasing
/// order. It gives the runs and the least id of each.
pub(super) fn write_by_id<S: Seal>(pages: &Pages<'_, S>, ids: &[RowId], written: &mut Vec<PageId>) -> Result<Keyed> {
    if increasing(ids) {
        return Ok((Vec::new(), Vec::new()));
    }
    let mut by_id: Vec<(RowId, u32)> = ids.iter().enumerate().map(|(at, &id)| Ok((id, count32(at)?))).collect::<Result<_>>()?;
    by_id.sort_unstable();
    let per_page = pages.capacity.checked_div(BY_ID).unwrap_or(1).max(1);
    let (mut runs, mut keys) = (Vec::new(), Vec::new());
    for (n, chunk) in by_id.chunks(per_page).enumerate() {
        let bytes: Vec<u8> = chunk.iter().flat_map(|(id, at)| id.to_le_bytes().into_iter().chain(at.to_le_bytes())).collect();
        let page = pages.put(&bytes, written)?;
        runs.push(Run::whole(count32(n.saturating_mul(per_page))?, count32(chunk.len())?, page));
        keys.push(chunk.first().map_or(0, |(id, _)| *id));
    }
    Ok((runs, keys))
}

/// The ids a page of them holds.
fn ids_of(bytes: &[u8]) -> Result<Vec<RowId>> {
    let (ids, rest) = bytes.as_chunks::<ID>();
    if !rest.is_empty() {
        return Err(corrupt("a page of row ids is not whole"));
    }
    Ok(ids.iter().map(|b| u64::from_le_bytes(*b)).collect())
}

impl Group {
    /// Its row ids, in its rows' order.
    ///
    /// # Errors
    ///
    /// As `Pages::get`, and SQLCODE -916 if a page of them is malformed.
    pub fn row_ids<S: Seal>(&self, pages: &Pages<'_, S>) -> Result<Vec<RowId>> {
        if self.ids.is_empty() {
            return Ok((self.first..=self.last).collect());
        }
        let mut out = Vec::with_capacity(usize::try_from(self.rows).unwrap_or(0));
        for run in &self.ids {
            out.extend(pages.with(run.page, ids_of)?);
        }
        Ok(out)
    }

    /// The position of row `id` in the group, if it is there.
    ///
    /// # Errors
    ///
    /// As `row_ids`.
    pub fn position<S: Seal>(&self, pages: &Pages<'_, S>, id: RowId) -> Result<Option<u32>> {
        if id < self.first || id > self.last {
            return Ok(None);
        }
        if self.ids.is_empty() {
            return Ok(u32::try_from(id.saturating_sub(self.first)).ok());
        }
        if !self.by_id.is_empty() {
            return self.position_by_id(pages, id);
        }
        // Ids ascend here, so `id` can be only in the last run whose first
        // id is at most `id`.
        let Some(run) = self.keyed(&self.ids, id) else { return Ok(None) };
        let ids = pages.with(run.page, ids_of)?;
        Ok(ids.binary_search(&id).ok().map(|at| run.first.saturating_add(u32::try_from(at).unwrap_or(u32::MAX))))
    }

    /// The run of `runs`, those its keys are of, that may hold `id`. It is
    /// the last whose least id is at most `id`.
    fn keyed<'r>(&self, runs: &'r [Run], id: RowId) -> Option<&'r Run> {
        runs.get(self.keys.partition_point(|&key| key <= id).checked_sub(1)?)
    }

    /// The position of row `id`, found by id, if it is there.
    fn position_by_id<S: Seal>(&self, pages: &Pages<'_, S>, id: RowId) -> Result<Option<u32>> {
        let Some(run) = self.keyed(&self.by_id, id) else { return Ok(None) };
        pages.with(run.page, |bytes| {
            let (entries, rest) = bytes.as_chunks::<BY_ID>();
            if !rest.is_empty() {
                return Err(corrupt("a page of positions by id is not whole"));
            }
            let id_of = |e: &[u8; BY_ID]| e.first_chunk::<ID>().map_or(0, |b| u64::from_le_bytes(*b));
            let at = entries.binary_search_by_key(&id, id_of).ok().and_then(|n| entries.get(n));
            Ok(at.and_then(|e| e.last_chunk::<4>()).map(|b| u32::from_le_bytes(*b)))
        })
    }
}
