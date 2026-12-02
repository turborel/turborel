//! \[DESIGN\] Rows read only while their statement is not canceled
//! (RULES.md D44), their weights counted as rows read of the session
//! (RULES.md D521) and, for a node of a plan that counts its progress, of
//! the node (RULES.md D2642) and, of a table's own rows, of the table
//! (RULES.md D2681).

use std::sync::Arc;

use super::Stop;
use crate::error::{Result, SqlError};
use crate::physical::{TOLD_EVERY, Watching};

/// `rows`, each read only while `stop`, if any, is not canceled, and
/// taken only if it was not canceled as the row was read. From a cancel
/// on, every read gives its error. The rows were cut short there, and a
/// row read as the cancel came is not taken, so none may seem to be the
/// last.
pub(crate) fn checked<T>(
    rows: impl Iterator<Item = Result<T>> + Send + 'static,
    stop: Option<Arc<Stop>>,
) -> impl Iterator<Item = Result<T>> + Send + 'static
where
    T: Send + 'static,
{
    counted(rows, stop, |_| 0)
}

/// \[DESIGN\] `checked`, with each item of `rows` weighed by `weigh` as
/// rows read. A row of a table or an index weighs one, and a batch weighs
/// its rows. The weights are added up as the rows are read and given to
/// the count of `stop`'s session once they are dropped (`Activity::read`).
/// So a row read costs no atomic count (RULES.md D521).
pub(crate) fn counted<T>(
    rows: impl Iterator<Item = Result<T>> + Send + 'static,
    stop: Option<Arc<Stop>>,
    weigh: fn(&T) -> u64,
) -> impl Iterator<Item = Result<T>> + Send + 'static
where
    T: Send + 'static,
{
    counted_for(rows, (stop, None), weigh)
}

/// \[EXTENSION\] `counted`, of a read of a table's own rows whose lock is
/// `table`'s first, if given. The weights read are added to the table's
/// rows read as they are to the session's, with the scans begun its second
/// gives, as the read ends (RULES.md D2681). A scan gives 1, and a morsel
/// of a scan split gives 0, its split counting the scan once.
pub(crate) fn counted_scan<T>(
    rows: impl Iterator<Item = Result<T>> + Send + 'static,
    stop: Option<Arc<Stop>>,
    weigh: fn(&T) -> u64,
    table: Option<(Arc<crate::txn::TableLock>, u64)>,
) -> impl Iterator<Item = Result<T>> + Send + 'static
where
    T: Send + 'static,
{
    watched_scan(rows, (stop, None), weigh, table)
}

/// \[EXTENSION\] `counted_scan`, the weights told also to `watch` as
/// `counted_for` tells them (RULES.md D2642, D2681).
pub(crate) fn watched_scan<T>(
    rows: impl Iterator<Item = Result<T>> + Send + 'static,
    (stop, watch): (Option<Arc<Stop>>, Option<Arc<Watching>>),
    weigh: fn(&T) -> u64,
    table: Option<(Arc<crate::txn::TableLock>, u64)>,
) -> impl Iterator<Item = Result<T>> + Send + 'static
where
    T: Send + 'static,
{
    let next = if watch.is_some() { TOLD_EVERY } else { u64::MAX };
    Checked { rows, stop, weigh, read: 0, cut: None, watch, told: 0, next, table }
}

/// \[EXTENSION\] `counted`, the weights told also to `watch`, the count of
/// the plan's node reading them, for its statement's progress (RULES.md
/// D2642). They are told at the end of each batch, as the weights since
/// the last pass `TOLD_EVERY` and as the rows end or are dropped. So a row
/// read costs a compare, and a batch one relaxed add on the reading
/// thread's stripe.
pub(crate) fn counted_for<T>(
    rows: impl Iterator<Item = Result<T>> + Send + 'static,
    (stop, watch): (Option<Arc<Stop>>, Option<Arc<Watching>>),
    weigh: fn(&T) -> u64,
) -> impl Iterator<Item = Result<T>> + Send + 'static
where
    T: Send + 'static,
{
    watched_scan(rows, (stop, watch), weigh, None)
}

/// The rows of `counted`.
struct Checked<I, T> {
    /// The rows.
    rows: I,
    /// What cancels them, if anything.
    stop: Option<Arc<Stop>>,
    /// How many rows each item counts as.
    weigh: fn(&T) -> u64,
    /// Their weights, not yet given to the count.
    read: u64,
    /// The error that cut them short, if one did.
    cut: Option<SqlError>,
    /// The count of the node reading them, if it counts.
    watch: Option<Arc<Watching>>,
    /// Of `read`, the weights told to `watch`.
    told: u64,
    /// The weight read at which `watch` is told next, never with none.
    next: u64,
    /// The lock of the table whose own rows they are, if they are, and the
    /// scans begun not yet given to its counts.
    table: Option<(Arc<crate::txn::TableLock>, u64)>,
}

impl<I: Iterator<Item = Result<T>>, T> Iterator for Checked<I, T> {
    type Item = Result<T>;

    fn next(&mut self) -> Option<Result<T>> {
        if let Some(e) = &self.cut {
            return Some(Err(e.clone()));
        }
        let looked = |flag: &Option<Arc<Stop>>| flag.as_deref().map_or(Ok(()), Stop::check);
        let read = looked(&self.stop).and_then(|()| {
            let row = self.rows.next();
            looked(&self.stop).map(|()| row)
        });
        match read {
            Ok(row) => {
                match &row {
                    Some(Ok(row)) => {
                        let weight = (self.weigh)(row);
                        self.read = self.read.saturating_add(weight);
                        // A batch tells at once, a row once a batch gathers.
                        if weight > 1 || self.read >= self.next {
                            self.tell();
                        }
                    }
                    Some(Err(_)) => {}
                    // The last read is counted now, not once the rows are
                    // dropped, which may be after their statement ends.
                    None => self.flush(),
                }
                row
            }
            Err(e) => {
                self.cut = Some(e.clone());
                Some(Err(e))
            }
        }
    }
}

impl<I, T> Checked<I, T> {
    /// Tells the node's count the weights read since it was last told.
    fn tell(&mut self) {
        if let Some(watch) = &self.watch {
            watch.add(self.read.saturating_sub(self.told));
            self.told = self.read;
            self.next = self.read.saturating_add(TOLD_EVERY);
        }
    }

    /// Gives the weights read to the counts.
    fn flush(&mut self) {
        if self.read > self.told {
            self.tell();
        }
        let read = std::mem::take(&mut self.read);
        self.told = 0;
        self.next = if self.watch.is_some() { TOLD_EVERY } else { u64::MAX };
        if let Some((lock, scans)) = self.table.as_mut() {
            lock.activity.scanned(std::mem::take(scans), read);
        }
        if let Some(stop) = self.stop.as_deref().filter(|_| read > 0) {
            stop.activity.read(read);
        }
    }
}

impl<I, T> Drop for Checked<I, T> {
    fn drop(&mut self) {
        self.flush();
    }
}
