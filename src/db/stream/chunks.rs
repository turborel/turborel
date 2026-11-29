//! \[DESIGN\] Rows of a spatial join that raises no error, read ahead of
//! their fetches in small groups (RULES.md D15, D38, D85). A group spares
//! the switches between the join's geometry work and the cursor's fetches,
//! and the whole result is never held. A reservation refused keeps the
//! row it was for, and the rows after are read one at a time again.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::error::{Result, SqlError};
use crate::exec::RowIter;
use crate::logical::Expr;
use crate::memory::{MemoryBudget, Reservation};
use crate::physical::Plan;
use crate::spill::row_bytes;
use crate::storage::Row;
use crate::txn::{Stop, checked};

/// \[DESIGN\] The most rows a group reads ahead between fetches.
const ROWS: usize = 64;

/// Whether the rows of `plan` are read ahead in groups. They are of an
/// inner spatial index join, under projections of columns alone, which
/// evaluate nothing whose timing reading ahead could change.
pub(super) fn eligible(mut plan: &Plan) -> bool {
    while let Plan::Project { exprs, input, .. } = plan {
        if exprs.iter().any(|expr| !matches!(expr, Expr::Column(_))) {
            return false;
        }
        plan = input;
    }
    let Plan::IndexJoin { spatial, outer: crate::physical::Preserved::Inner, .. } = plan else { return false };
    spatial.is_some()
}

/// The rows of `input`, read ahead in groups held of `budget`, no more
/// than `limit` bytes, and cancelled by `stop`.
pub(super) fn read(input: RowIter, budget: &Arc<MemoryBudget>, limit: usize, stop: Option<Arc<Stop>>) -> RowIter {
    let rows = buffered(input, budget, limit);
    // A cancel while a group fills fails this fetch at once, and every
    // later one, so it never reads as the end of the rows.
    Box::new(checked(rows, stop))
}

/// The rows of `input`, read ahead in groups, or `input` itself if the
/// room for a group's headers cannot be had of `budget` within `limit`.
fn buffered(input: RowIter, budget: &Arc<MemoryBudget>, limit: usize) -> RowIter {
    let bytes = headers(ROWS);
    if bytes > limit {
        return input;
    }
    let Ok(mut held) = budget.reserve(bytes, "spatial cursor output lookahead") else { return input };
    let mut rows = VecDeque::new();
    let allocated = rows.try_reserve_exact(ROWS);
    if allocated.is_err() {
        return input;
    }
    let header = headers(rows.capacity());
    if header > limit {
        return input;
    }
    let resized = held.resize(header);
    if resized.is_err() {
        return input;
    }
    Box::new(Buffered {
        input,
        rows,
        overflow: None,
        failure: None,
        ended: false,
        started: false,
        batching: true,
        held,
        header,
        used: header,
        limit,
    })
}

/// The bytes of a group of `rows` rows before their values.
fn headers(rows: usize) -> usize {
    size_of::<Buffered>().saturating_add(rows.saturating_mul(size_of::<Row>()))
}

/// Rows read ahead in groups.
struct Buffered {
    input: RowIter,
    /// The group read ahead and not yet fetched.
    rows: VecDeque<Row>,
    /// The row that did not fit its group, held once, as any operator
    /// holds the row it gives, and given after the group.
    overflow: Option<Row>,
    /// The error that ended reading, given after the group.
    failure: Option<SqlError>,
    /// No row is left to read.
    ended: bool,
    /// The first row was given, which is read alone.
    started: bool,
    /// Rows are still read in groups, as no reservation was refused.
    batching: bool,
    held: Reservation,
    /// The bytes of a group's headers.
    header: usize,
    /// The bytes the group holds now.
    used: usize,
    /// The most bytes a group holds.
    limit: usize,
}

impl Buffered {
    /// The next row of the input, read alone.
    fn direct(&mut self) -> Option<Result<Row>> {
        let row = self.input.next();
        self.ended = row.as_ref().is_none_or(Result::is_err);
        row
    }

    /// Whether `row` fits the group, its bytes reserved if so.
    fn reserve_row(&mut self, row: &Row) -> bool {
        let size = row_bytes(row);
        let used = self.used.saturating_add(size);
        if used > self.limit {
            return false;
        }
        if used > self.held.bytes() {
            // Reserved for the rest of the group as if each were as long
            // as this row, so the shared budget's lock is not taken for
            // each row. A longer row later is checked again.
            let rest = ROWS.saturating_sub(self.rows.len());
            let forecast = self.used.saturating_add(size.saturating_mul(rest)).min(self.limit);
            let reserved = self.held.resize(forecast);
            if reserved.is_err() {
                return false;
            }
        }
        self.used = used;
        true
    }

    /// Reads the next group, up to the first row that does not fit, the
    /// first error or the end.
    fn fill(&mut self) {
        self.used = self.header;
        for _ in 0..ROWS {
            let row = match self.input.next() {
                Some(Ok(row)) => row,
                Some(Err(error)) => {
                    self.failure = Some(error);
                    self.ended = true;
                    return;
                }
                None => {
                    self.ended = true;
                    return;
                }
            };
            let reserved = self.reserve_row(&row);
            if !reserved {
                self.overflow = Some(row);
                self.batching = false;
                return;
            }
            self.rows.push_back(row);
        }
    }
}

impl Iterator for Buffered {
    type Item = Result<Row>;

    fn next(&mut self) -> Option<Self::Item> {
        if !self.started {
            self.started = true;
            return self.direct();
        }
        if self.rows.is_empty() && self.overflow.is_none() && !self.ended {
            if !self.batching {
                return self.direct();
            }
            self.fill();
        }
        let row = self.rows.pop_front().or_else(|| self.overflow.take());
        if let Some(row) = row {
            return Some(Ok(row));
        }
        self.failure.take().map(Err)
    }
}

#[cfg(test)]
mod tests;
