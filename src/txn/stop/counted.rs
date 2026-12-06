//! \[DESIGN\] Rows read only while their statement is not canceled
//! (RULES.md D44), their weights counted as rows read of the session
//! (RULES.md D521) and, for a node of a plan that counts its progress, of
//! the node (RULES.md D2642) and, of a table's own rows, of the table
//! (RULES.md D2681).

use std::sync::Arc;

use super::{Looks, Stop};
use crate::error::{Result, SqlError};
use crate::physical::{Count, TOLD_EVERY};

/// `rows`, read while `stop`, if any, is not canceled, a cancel seen
/// within a few rows of it, at the first row of a window and as the rows
/// end (`Looks`, RULES.md D3892). From a cancel on, every read gives its
/// error. The rows were cut short there, and no read that ends them is
/// taken past a cancel, so none may seem to be the last.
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
    Checked { rows, stop, weigh, read: 0, looks: Looks::default(), cut: None, told: (), table: None }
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
    Checked { rows, stop, weigh, read: 0, looks: Looks::default(), cut: None, told: (), table }
}

/// \[EXTENSION\] `counted_scan`, the weights told also to `watch` as
/// `counted_for` tells them (RULES.md D2642, D2681). Rows of no count to
/// tell are read by the loop that tells none, so a statement watched by
/// no one pays nothing for it.
pub(crate) fn watched_scan<T>(
    rows: impl Iterator<Item = Result<T>> + Send + 'static,
    (stop, watch): (Option<Arc<Stop>>, Option<Count>),
    weigh: fn(&T) -> u64,
    table: Option<(Arc<crate::txn::TableLock>, u64)>,
) -> impl Iterator<Item = Result<T>> + Send + 'static
where
    T: Send + 'static,
{
    match watch {
        None => Either::Plain(Checked { rows, stop, weigh, read: 0, looks: Looks::default(), cut: None, told: (), table }),
        Some(watch) => {
            let told = Told { watch, given: 0, next: TOLD_EVERY };
            Either::Told(Checked { rows, stop, weigh, read: 0, looks: Looks::default(), cut: None, told, table })
        }
    }
}

/// \[EXTENSION\] `counted`, the weights told also to `watch`, the count of
/// the plan's node reading them, for its statement's progress (RULES.md
/// D2642). They are told at the end of each batch, as the weights since
/// the last pass `TOLD_EVERY` and as the rows end or are dropped. So a row
/// read costs a compare, and a batch one relaxed add on the reading
/// thread's stripe.
pub(crate) fn counted_for<T>(
    rows: impl Iterator<Item = Result<T>> + Send + 'static,
    (stop, watch): (Option<Arc<Stop>>, Option<Count>),
    weigh: fn(&T) -> u64,
) -> impl Iterator<Item = Result<T>> + Send + 'static
where
    T: Send + 'static,
{
    watched_scan(rows, (stop, watch), weigh, None)
}

/// The rows of `watched_scan`, of no count to tell or of one.
enum Either<I, T> {
    /// Rows that tell no node's count.
    Plain(Checked<I, T, ()>),
    /// Rows that tell their node's count.
    Told(Checked<I, T, Told>),
}

impl<I: Iterator<Item = Result<T>>, T> Iterator for Either<I, T> {
    type Item = Result<T>;

    #[inline]
    fn next(&mut self) -> Option<Result<T>> {
        match self {
            Either::Plain(rows) => rows.next(),
            Either::Told(rows) => rows.next(),
        }
    }
}

/// What rows tell of their weights read to a node's count, if anything.
trait Tells {
    /// Notes the weights read so far, `read`, the last of weight `weight`.
    fn read(&mut self, read: u64, weight: u64);

    /// Tells all of `read`, the weights read so far, and begins again.
    fn flush(&mut self, read: u64);
}

impl Tells for () {
    #[inline]
    fn read(&mut self, _: u64, _: u64) {}

    #[inline]
    fn flush(&mut self, _: u64) {}
}

/// What rows tell their node's count.
struct Told {
    /// The count of the node reading them.
    watch: Count,
    /// Of the weights read, those given to `watch`.
    given: u64,
    /// The weight read at which `watch` is told next.
    next: u64,
}

impl Told {
    /// Tells the count the weights read since it was last told, `read` in
    /// all.
    fn tell(&mut self, read: u64) {
        self.watch.add(read.saturating_sub(self.given));
        self.given = read;
        self.next = read.saturating_add(TOLD_EVERY);
    }
}

impl Tells for Told {
    #[inline]
    fn read(&mut self, read: u64, weight: u64) {
        // A batch tells at once, a row once a batch gathers.
        if weight > 1 || read >= self.next {
            self.tell(read);
        }
    }

    fn flush(&mut self, read: u64) {
        if read > self.given {
            self.tell(read);
        }
        (self.given, self.next) = (0, TOLD_EVERY);
    }
}

/// The rows of `counted`, telling `told` of them.
struct Checked<I, T, W: Tells> {
    /// The rows.
    rows: I,
    /// What cancels them, if anything.
    stop: Option<Arc<Stop>>,
    /// How many rows each item counts as.
    weigh: fn(&T) -> u64,
    /// Their weights, not yet given to the count.
    read: u64,
    /// Where they look for a cancel (RULES.md D3892).
    looks: Looks,
    /// The error that cut them short, if one did.
    cut: Option<SqlError>,
    /// What they tell the count of the node reading them, if it counts.
    told: W,
    /// The lock of the table whose own rows they are, if they are, and the
    /// scans begun not yet given to its counts.
    table: Option<(Arc<crate::txn::TableLock>, u64)>,
}

impl<I: Iterator<Item = Result<T>>, T, W: Tells> Iterator for Checked<I, T, W> {
    type Item = Result<T>;

    fn next(&mut self) -> Option<Result<T>> {
        if let Some(e) = &self.cut {
            return Some(Err(e.clone()));
        }
        // A row is looked for a cancel before, the first of a window after
        // too, and the rows' end in full (RULES.md D3892).
        let stop = self.stop.as_deref();
        let looks = &mut self.looks;
        let read = looks.look(stop).and_then(|()| match self.rows.next() {
            None => Looks::ended(stop).map(|()| None),
            row => looks.read(stop).map(|()| row),
        });
        match read {
            Ok(row) => {
                match &row {
                    Some(Ok(row)) => {
                        let weight = (self.weigh)(row);
                        self.read = self.read.saturating_add(weight);
                        // A batch, a look's worth of rows, makes the next
                        // look a full one, each batch looked at in full.
                        if weight > 1 {
                            self.looks = Looks::default();
                        }
                        self.told.read(self.read, weight);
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

impl<I, T, W: Tells> Checked<I, T, W> {
    /// Gives the weights read to the counts.
    fn flush(&mut self) {
        self.told.flush(self.read);
        let read = std::mem::take(&mut self.read);
        if let Some((lock, scans)) = self.table.as_mut() {
            lock.activity.scanned(std::mem::take(scans), read);
        }
        if let Some(stop) = self.stop.as_deref().filter(|_| read > 0) {
            stop.activity.read(read);
        }
    }
}

impl<I, T, W: Tells> Drop for Checked<I, T, W> {
    fn drop(&mut self) {
        self.flush();
    }
}
