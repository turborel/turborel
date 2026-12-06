//! \[EXTENSION\] Keys moved between ranges while transactions run (RULES.md
//! D3614 to D3617). A split gives the keys of a range from a key up to an
//! empty range. A merge gives every key and record of a range to the range
//! below it. Each is a run of steps, each one SERIALIZABLE transaction of
//! one range, ordered so that a key is held by one range at every moment
//! and no step runs on a key while it is copied.
//!
//! A split of range A at key k into range B:
//!
//! 1. B, holding no bounds and no row, becomes INCOMING from A, to hold k
//!    up to A's end. It holds every step back.
//! 2. A ends at k, B above it. A step on A of a key from k up is sent to
//!    B, and held back there. A step on A that read A's bounds before is
//!    refused at its commit, as it read what this step changed.
//! 3. A's rows from k up are copied to B in batches, each batch written
//!    whole or not at all and so copied again whole if a try failed.
//! 4. B serves.
//! 5. A's rows from k up are removed, as A holds them no more.
//! 6. The range that was above A is told B is below it.
//!
//! A merge of range B into range A, the range below it:
//!
//! 1. B becomes MERGING into A and holds every step back.
//! 2. B's rows and transaction records are copied to A in batches. A
//!    serves none of them yet, as its bounds end where B's begin.
//! 3. A takes B's end, and the range above B.
//! 4. B is FORWARDED to A, its rows and records removed. Every step on B
//!    is sent to A from then on, a record's too, as an intent may name B
//!    as its anchor. So B's number is never used again for other keys.
//! 5. The range that was above B is told A is below it.
//!
//! Each run looks at both ranges' bounds first and goes on from the step
//! they show it reached, so a split or a merge cut off by a failure is
//! finished by running it again.
//!
//! A batch is the client's batch bytes of rows (`Ranges::batched`,
//! RULES.md D3925). Each read takes as many rows as the batch bytes over
//! the mean width of the rows read so far, the first read one row, so a
//! batch holds about its bytes whatever the rows' width.

use super::bounds::{self, Bounds, State, wrong};
use super::patience::Patience;
use super::steps::{number, quoted, rows, run, within};
use super::{RangeError, Ranges, Result};
use crate::agent::Connected;

/// \[DESIGN\] The default bytes of rows a batch of a move copies in one
/// statement (RULES.md D3925). A batch costs a statement's fixed time, a
/// round trip and the commit's sync, about 2 ms, beside the time its
/// bytes take to cross, and a step on the keys moved is held back for
/// both. A batch whose bytes take as long to cross as the fixed time
/// spends half the move's time on the bytes and holds a step back at most
/// twice the fixed time. At a gigabit link's 125 MB a second that is
/// 250 KB, so 256 KiB.
pub const DEFAULT_BATCH_BYTES: usize = 256 * 1024;
/// \[DESIGN\] The most bytes of rows a batch may copy, a quarter of the
/// longest message a server takes by default (`MAX_BODY`). A row is
/// written as SQL in at most twice its bytes, each quote doubled, and the
/// quotes, commas and parentheses around its eight values add at most as
/// many again as its least text, so the INSERT of a batch stays within
/// four times its bytes.
pub const MOST_BATCH_BYTES: usize = 4 * 1024 * 1024;

/// The columns of KV a move copies, NULL kept apart from text.
const KV_COLUMNS: &str = "K, V, WTS, RTS, COALESCE(ITX, ''), COALESCE(IV, ''), COALESCE(ITS, 0), COALESCE(IANCHOR, 0)";
/// The columns of TXNS a move copies.
const TXNS_COLUMNS: &str = "TX, STATUS, TS, DEADLINE";

/// A row of KV or TXNS as a move reads it, its key first.
type Row = Vec<String>;

/// A row of KV, read with `KV_COLUMNS`, as SQL writes it in VALUES. An
/// empty ITX is a row with no intent, as an intent always names its
/// transaction.
fn kv_values(row: &Row) -> String {
    let text = |at: usize| quoted(row.get(at).map_or("", String::as_str));
    let whole = |at: usize| number(row.get(at));
    let intent = row.get(4).is_some_and(|tx| !tx.is_empty());
    if intent {
        return format!("({}, {}, {}, {}, {}, {}, {}, {})", text(0), text(1), whole(2), whole(3), text(4), text(5), whole(6), whole(7));
    }
    format!("({}, {}, {}, {}, NULL, NULL, NULL, NULL)", text(0), text(1), whole(2), whole(3))
}

/// A row of TXNS, read with `TXNS_COLUMNS`, as SQL writes it in VALUES.
fn txns_values(row: &Row) -> String {
    let text = |at: usize| quoted(row.get(at).map_or("", |t| t.trim()));
    format!("({}, {}, {}, {})", text(0), text(1), number(row.get(2)), number(row.get(3)))
}

/// A table a move copies: its name, the columns it reads and those its
/// rows are written to, how a row is written back, and its key's column.
struct Table {
    name: &'static str,
    columns: &'static str,
    into: &'static str,
    values: fn(&Row) -> String,
    key: &'static str,
}

/// The keys and values.
const KV: Table = Table { name: "KV", columns: KV_COLUMNS, into: "K, V, WTS, RTS, ITX, IV, ITS, IANCHOR", values: kv_values, key: "K" };
/// The records of transactions.
const TXNS: Table = Table { name: "TXNS", columns: TXNS_COLUMNS, into: TXNS_COLUMNS, values: txns_values, key: "TX" };

/// `bytes` as a batch's bytes (RULES.md D3925).
///
/// # Errors
///
/// SQLCODE -910 if it is 0 or past `MOST_BATCH_BYTES`.
pub(super) fn batch_bytes(bytes: usize) -> Result<usize> {
    if (1..=MOST_BATCH_BYTES).contains(&bytes) {
        return Ok(bytes);
    }
    Err(wrong(&format!("a move's batch takes from 1 to {MOST_BATCH_BYTES} bytes, not {bytes}")))
}

/// The bytes of `row` as read.
fn width(row: &Row) -> usize {
    row.iter().map(String::len).sum()
}

/// How many rows a move reads next, of `bytes` a batch: one at first,
/// then `bytes` over the mean width of the rows `read` so far, of `seen`
/// bytes, at least one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Reading {
    bytes: usize,
    read: usize,
    seen: usize,
}

impl Reading {
    /// The first read of a batch of `bytes`.
    fn of(bytes: usize) -> Reading {
        Reading { bytes, read: 0, seen: 0 }
    }

    /// The rows to read next.
    fn rows(&self) -> usize {
        let mean = self.seen.checked_div(self.read).unwrap_or(self.bytes).max(1);
        self.bytes.checked_div(mean).unwrap_or(1).max(1)
    }

    /// Notes `rows` read.
    fn note(&mut self, rows: &[Row]) {
        self.read = self.read.saturating_add(rows.len());
        self.seen = self.seen.saturating_add(rows.iter().map(width).sum());
    }
}

/// The rows of `table` after the key `after`, or from the first, at most
/// `most`, in the order of their keys, read in their own transaction.
fn batch(c: &mut Connected, schema: &str, (table, most): (&Table, usize), after: Option<&str>) -> Result<Vec<Row>> {
    let past = after.map_or_else(String::new, |key| format!(" WHERE {} > {}", table.key, quoted(key)));
    let sql = format!("SELECT {} FROM {schema}.{}{past} ORDER BY {} FETCH FIRST {most} ROWS ONLY", table.columns, table.name, table.key);
    within(c, |_| false, |c| rows(c, &sql))
}

/// The keys of `rows`, each as an SQL literal.
fn keys_of(rows: &[&Row]) -> Vec<String> {
    rows.iter().map(|row| quoted(row.first().map_or("", String::as_str))).collect()
}

/// Writes `rows` of `table` to the range `c` is connected to in one
/// transaction, each row there of the same key removed first, so a batch
/// copied again is copied once.
fn write(c: &mut Connected, schema: &str, table: &Table, rows: &[&Row]) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let values: Vec<String> = rows.iter().map(|row| (table.values)(row)).collect();
    let removed = format!("DELETE FROM {schema}.{} WHERE {} IN ({})", table.name, table.key, keys_of(rows).join(", "));
    let inserted = format!("INSERT INTO {schema}.{} ({}) VALUES {}", table.name, table.into, values.join(", "));
    within(
        c,
        |()| true,
        |c| {
            run(c, &removed)?;
            run(c, &inserted)
        },
    )
}

/// Removes the rows of `table` of the range `c` is connected to whose
/// keys are those of `rows`, in one transaction.
fn remove(c: &mut Connected, schema: &str, table: &Table, rows: &[&Row]) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let sql = format!("DELETE FROM {schema}.{} WHERE {} IN ({})", table.name, table.key, keys_of(rows).join(", "));
    within(c, |()| true, |c| run(c, &sql))
}

/// The bounds of range `range`, or none.
fn bounds_of(ranges: &Ranges, range: u64) -> Result<Option<Bounds>> {
    ranges.on(range, |c| within(c, |_| false, |c| bounds::of(c, &ranges.schema)))
}

/// Sets range `range`'s bounds to `to` if they are `from`, none for a
/// range with none, in one transaction. Whether they were.
fn set_bounds(ranges: &Ranges, range: u64, (from, to): (Option<&Bounds>, &Bounds)) -> Result<bool> {
    let schema = &ranges.schema;
    ranges.on(range, |c| {
        within(
            c,
            |set| *set,
            |c| {
                let now = bounds::of(c, schema)?;
                if now.as_ref() != from {
                    return Ok(false);
                }
                run(c, &format!("DELETE FROM {schema}.BOUNDS"))?;
                run(c, &format!("INSERT INTO {schema}.BOUNDS VALUES {}", to.row()))?;
                Ok(true)
            },
        )
    })
}

/// Sets range `range`'s bounds as `set_bounds` does, failing with `why` if
/// they were not `from`.
fn change_bounds(ranges: &Ranges, range: u64, (from, to): (Option<&Bounds>, &Bounds), why: &str) -> Result<()> {
    let set = set_bounds(ranges, range, (from, to))?;
    if set { Ok(()) } else { Err(wrong(why)) }
}

/// The refusal of a split into `target`, which is no empty range.
fn not_a_target(target: u64) -> RangeError {
    wrong(&format!("range {target} is not empty, or keeps bounds of another move"))
}

/// Whether the range `c` is connected to holds no row and no record.
fn empty(c: &mut Connected, schema: &str) -> Result<bool> {
    let count = |on: &mut Connected, table: &str| -> Result<u64> {
        Ok(rows(on, &format!("SELECT COUNT(*) FROM {schema}.{table}"))?.first().map_or(0, |row| number(row.first())))
    };
    let (keys, records) = (count(c, "KV")?, count(c, "TXNS")?);
    Ok(keys == 0 && records == 0)
}

/// `rows` in runs of at most `most` bytes each, a run at least one row.
fn parts<'a>(rows: &'a [&'a Row], most: usize) -> Vec<&'a [&'a Row]> {
    let mut runs = Vec::new();
    let (mut start, mut bytes) = (0_usize, 0_usize);
    for (at, row) in rows.iter().enumerate() {
        let size = width(row);
        if at > start && bytes.saturating_add(size) > most {
            runs.push(rows.get(start..at).unwrap_or_default());
            (start, bytes) = (at, 0);
        }
        bytes = bytes.saturating_add(size);
    }
    if start < rows.len() {
        runs.push(rows.get(start..).unwrap_or_default());
    }
    runs
}

/// Runs `step`, a move's, again while it fails as a conflict, as a
/// transaction it read the bounds of changed them, after the doubling
/// waits of `patience` until its limit (RULES.md D3924). Each step of a
/// move sets bounds only if they are still those read, so a move run
/// again takes up where it stopped (RULES.md D3614).
fn again<T>(mut patience: Patience, mut step: impl FnMut() -> Result<T>) -> Result<T> {
    loop {
        match step() {
            Err(RangeError::Conflict(why)) => {
                if !patience.wait() {
                    return Err(RangeError::Conflict(why));
                }
            }
            done => return done,
        }
    }
}

impl Ranges {
    /// \[EXTENSION\] The bounds range `range` keeps, none if it keeps none
    /// (RULES.md D3612).
    ///
    /// # Errors
    ///
    /// As the range's node fails the read.
    pub fn bounds(&self, range: u64) -> Result<Option<Bounds>> {
        bounds_of(self, range)
    }

    /// \[EXTENSION\] Gives range `range`, keeping no bounds, every key, so
    /// later splits divide them (RULES.md D3612). Every client of the
    /// ranges then routes by their bounds.
    ///
    /// # Errors
    ///
    /// As the range's node fails it; SQLCODE -910 if the range keeps
    /// other bounds already.
    pub fn bound(&self, range: u64) -> Result<()> {
        let whole = Bounds { state: State::Serving, low: String::new(), high: None, below: 0, above: 0, peer: 0 };
        let kept = bounds_of(self, range)?;
        if kept.as_ref() == Some(&whole) {
            return Ok(());
        }
        change_bounds(self, range, (None, &whole), &format!("range {range} keeps bounds already"))
    }

    /// \[EXTENSION\] Splits range `source` at `at`: the keys it holds from
    /// `at` up go to range `target`, which holds nothing and keeps no
    /// bounds, as the module's documentation tells (RULES.md D3614). Run
    /// again after a failure, it finishes the split.
    ///
    /// # Errors
    ///
    /// As a range's node fails a step; SQLCODE -910 if `source` does not
    /// serve keys on both sides of `at`, or `target` is not empty or keeps
    /// bounds of another move. A step that conflicts is run again, as
    /// `again` tells.
    pub fn split(&self, source: u64, at: &str, target: u64) -> Result<()> {
        again(Patience::new(self.wait), || self.split_once(source, at, target))
    }

    /// `split`, once.
    fn split_once(&self, source: u64, at: &str, target: u64) -> Result<()> {
        let to = self.split_begun(source, at, target)?;
        let moved = |key: &str| key >= at;
        if to.state == State::Incoming {
            self.copy((source, target), &moved, &KV)?;
            let serving = Bounds { state: State::Serving, ..to.clone() };
            change_bounds(self, target, (Some(&to), &serving), &format!("range {target} changed as it was split into"))?;
        }
        self.drop_moved(source, &moved)?;
        self.tell_below(to.above, (source, target))
    }

    /// The bounds of `target` once a split of `source` at `at` into
    /// `target` has taken its first two steps.
    fn split_begun(&self, source: u64, at: &str, target: u64) -> Result<Bounds> {
        let from = bounds_of(self, source)?.ok_or_else(|| wrong(&format!("range {source} keeps no bounds")))?;
        let to = match bounds_of(self, target)? {
            Some(to) => to,
            None => self.split_into((source, &from), at, target)?,
        };
        if to.peer != source || to.low.as_str() != at {
            return Err(not_a_target(target));
        }
        let narrowed = from.high.as_deref() == Some(at) && from.above == target;
        match to.state {
            // Copied already: only what the source still holds of the
            // target's keys is left to remove.
            State::Serving => {
                if narrowed {
                    Ok(to)
                } else {
                    Err(wrong(&format!("range {source} changed as it was split")))
                }
            }
            State::Incoming => {
                if !narrowed {
                    self.split_ends((source, &from), (at, target), &to)?;
                }
                Ok(to)
            }
            // A range merged away is never given keys again, as an intent
            // may name it as its anchor (RULES.md D3617).
            State::Merging | State::Forwarded => Err(not_a_target(target)),
        }
    }

    /// The first step of a split of `source`, of bounds `from`, at `at`
    /// into `target`, which keeps no bounds: `target`, if empty, becomes
    /// INCOMING. Its bounds then.
    fn split_into(&self, (source, from): (u64, &Bounds), at: &str, target: u64) -> Result<Bounds> {
        if from.state != State::Serving || !from.takes(at) || from.low.as_str() == at {
            return Err(wrong(&format!("range {source} does not serve keys on both sides of {at}")));
        }
        let empty = self.on(target, |c| within(c, |_| false, |c| empty(c, &self.schema)))?;
        if !empty {
            return Err(not_a_target(target));
        }
        let (high, above) = (from.high.clone(), from.above);
        let to = Bounds { state: State::Incoming, low: at.to_owned(), high, below: source, above, peer: source };
        change_bounds(self, target, (None, &to), &format!("range {target} changed as it was split into"))?;
        Ok(to)
    }

    /// The second step of a split of `source`, of bounds `from`, at `at`
    /// into `target`, of bounds `to`: `source` ends at `at`, `target` above
    /// it.
    fn split_ends(&self, (source, from): (u64, &Bounds), (at, target): (&str, u64), to: &Bounds) -> Result<()> {
        let why = format!("range {source} changed as it was split");
        if from.state != State::Serving || from.high != to.high {
            return Err(wrong(&why));
        }
        let ends = Bounds { high: Some(at.to_owned()), above: target, ..from.clone() };
        change_bounds(self, source, (Some(from), &ends), &why)
    }

    /// \[EXTENSION\] Merges range `right` into range `left`, the range below
    /// it: every key and record `right` holds goes to `left`, and `right`
    /// sends every step to `left` from then on, as the module's
    /// documentation tells (RULES.md D3615). Run again after a failure, it
    /// finishes the merge.
    ///
    /// # Errors
    ///
    /// As a range's node fails a step; SQLCODE -910 if the two do not serve
    /// keys next to each other, `left` below. A step that conflicts is run
    /// again, as `again` tells.
    pub fn merge(&self, left: u64, right: u64) -> Result<()> {
        again(Patience::new(self.wait), || self.merge_once(left, right))
    }

    /// `merge`, once.
    fn merge_once(&self, left: u64, right: u64) -> Result<()> {
        let missing = |range: u64| wrong(&format!("range {range} keeps no bounds"));
        let low = bounds_of(self, left)?.ok_or_else(|| missing(left))?;
        let high = bounds_of(self, right)?.ok_or_else(|| missing(right))?;
        let forwarded = match high.state {
            State::Forwarded => {
                if high.peer != left {
                    return Err(wrong(&format!("range {right} was merged into range {}", high.peer)));
                }
                high
            }
            State::Serving | State::Merging | State::Incoming => {
                let given = self.merge_given((left, &low), (right, high))?;
                let forwarded = Bounds { state: State::Forwarded, ..given.clone() };
                change_bounds(self, right, (Some(&given), &forwarded), &format!("range {right} changed as it was merged"))?;
                forwarded
            }
        };
        self.drop_moved(right, &|_: &str| true)?;
        self.drop_records(right)?;
        self.tell_below(forwarded.above, (right, left))
    }

    /// The bounds of `right`, MERGING into `left`, once a merge's first
    /// three steps are taken: `left`, of bounds `low`, holds every key and
    /// record of `right`, of bounds `high`.
    fn merge_given(&self, (left, low): (u64, &Bounds), (right, high): (u64, Bounds)) -> Result<Bounds> {
        let taken = high.state == State::Merging && high.high == low.high;
        if taken {
            return Ok(high);
        }
        if low.state != State::Serving || low.high.as_deref() != Some(high.low.as_str()) || low.above != right {
            return Err(wrong(&format!("ranges {left} and {right} do not serve keys next to each other, {left} below")));
        }
        let merging = Bounds { state: State::Merging, peer: left, ..high.clone() };
        match high.state {
            State::Serving => {
                change_bounds(self, right, (Some(&high), &merging), &format!("range {right} changed as it was merged"))?;
            }
            State::Merging => {
                if high.peer != left {
                    return Err(wrong(&format!("range {right} is merging into range {}", high.peer)));
                }
            }
            State::Incoming | State::Forwarded => return Err(wrong(&format!("range {right} is in another move"))),
        }
        self.copy((right, left), &|_: &str| true, &KV)?;
        self.copy((right, left), &|_: &str| true, &TXNS)?;
        let widened = Bounds { high: merging.high.clone(), above: merging.above, ..low.clone() };
        change_bounds(self, left, (Some(low), &widened), &format!("range {left} changed as it was merged"))?;
        Ok(merging)
    }

    /// Copies the rows of `table` of range `from` whose keys `moved` takes
    /// to range `to`, a batch at a time.
    fn copy(&self, (from, to): (u64, u64), moved: &dyn Fn(&str) -> bool, table: &Table) -> Result<()> {
        let schema = &self.schema;
        let (mut after, mut reading): (Option<String>, _) = (None, Reading::of(self.batch_bytes));
        loop {
            let read = self.on(from, |c| batch(c, schema, (table, reading.rows()), after.as_deref()))?;
            reading.note(&read);
            let Some(last) = read.last().and_then(|row| row.first()).cloned() else { return Ok(()) };
            let taken: Vec<&Row> = read.iter().filter(|row| row.first().is_some_and(|key| moved(key.as_str()))).collect();
            for part in parts(&taken, self.batch_bytes) {
                self.on(to, |c| write(c, schema, table, part))?;
            }
            after = Some(last);
        }
    }

    /// Removes the rows of range `range` whose keys `moved` takes, a batch
    /// at a time.
    fn drop_moved(&self, range: u64, moved: &dyn Fn(&str) -> bool) -> Result<()> {
        let schema = &self.schema;
        let (mut after, mut reading): (Option<String>, _) = (None, Reading::of(self.batch_bytes));
        loop {
            let read = self.on(range, |c| batch(c, schema, (&KV, reading.rows()), after.as_deref()))?;
            reading.note(&read);
            let Some(last) = read.last().and_then(|row| row.first()).cloned() else { return Ok(()) };
            let gone: Vec<&Row> = read.iter().filter(|row| row.first().is_some_and(|key| moved(key.as_str()))).collect();
            self.on(range, |c| remove(c, schema, &KV, &gone))?;
            after = Some(last);
        }
    }

    /// Removes every record of range `range`, which a merge copied.
    fn drop_records(&self, range: u64) -> Result<()> {
        let schema = &self.schema;
        self.on(range, |c| within(c, |()| true, |c| run(c, &format!("DELETE FROM {schema}.TXNS"))))
    }

    /// Tells range `range`, if one, that `now` is below it in place of
    /// `was`, if it still names `was`.
    fn tell_below(&self, range: u64, (was, now): (u64, u64)) -> Result<()> {
        if range == 0 {
            return Ok(());
        }
        let Some(above) = bounds_of(self, range)? else { return Ok(()) };
        if above.below != was {
            return Ok(());
        }
        set_bounds(self, range, (Some(&above), &Bounds { below: now, ..above.clone() }))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D3925. A move's batch takes from 1 to
    /// `MOST_BATCH_BYTES` bytes and refuses 0 and one past it. Its first
    /// read takes one row, and each read after it the batch bytes over the
    /// mean width of the rows read, at least one. The most is a quarter of
    /// the longest message a server takes by default. Rows are written in runs
    /// of at most the batch bytes, a run at least one row, so a smaller
    /// batch makes more statements.
    #[test]
    fn a_batch_is_its_bytes_of_rows() {
        let quarter = u32::try_from(MOST_BATCH_BYTES.saturating_mul(4)).unwrap();
        assert_eq!(quarter, turborel_protocol::MAX_BODY, "a quarter of the longest message");
        assert_eq!(batch_bytes(1).unwrap(), 1);
        assert_eq!(batch_bytes(MOST_BATCH_BYTES).unwrap(), MOST_BATCH_BYTES);
        for refused in [0, MOST_BATCH_BYTES.saturating_add(1)] {
            let Err(RangeError::Failed(failure)) = batch_bytes(refused) else { panic!("{refused} taken") };
            assert_eq!(failure.sqlcode, -910_i32, "{refused}");
        }
        let mut reading = Reading::of(1000);
        assert_eq!(reading.rows(), 1, "one row first");
        reading.note(&[vec!["k".repeat(60), "v".repeat(40)]]);
        assert_eq!(reading.rows(), 10, "1000 bytes over rows of 100");
        reading.note(&[vec!["k".repeat(300)]]);
        assert_eq!(reading.rows(), 5, "over the mean of 200");
        assert_eq!(Reading::of(10).rows(), 1);
        let wide = Reading { bytes: 10, read: 1, seen: 100 };
        assert_eq!(wide.rows(), 1, "at least one row");
        let rows: Vec<Row> = (0..10_u32).map(|n| vec![format!("{n:0>10}")]).collect();
        let held: Vec<&Row> = rows.iter().collect();
        assert_eq!(parts(&held, 1000).len(), 1);
        assert_eq!(parts(&held, 20).len(), 5, "two rows of ten bytes a run");
        assert_eq!(parts(&held, 1).len(), 10, "a run at least one row");
    }
}
