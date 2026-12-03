//! \[DESIGN\] Window functions, EXCEPT and INTERSECT run in parallel
//! (RULES.md D295). Their rows are split by morsels into partitions of a
//! key, a window's partitioning or a set operation's compared columns, so
//! that rows a function or a comparison takes together share one. Then
//! each partition is run by the serial operator on a thread of its own, its rows
//! in the order they came. No partition's result depends on another's
//! rows [ISO/IEC 9075-2:2023 §7.15 GR3; ISO/IEC 9075:1992 §7.10 GR1b].
//!
//! A partition's rows are held in a list that spills, each of its share
//! of a work area, and its operator runs in its share too, so the parts
//! together hold one work area (RULES.md D38), each spilling on its own.
//! Each partition's result is held in a list of its own share of the
//! grant that spills too (RULES.md D1227), and the lists are merged back
//! as the statement reads them, in the order the operator alone gives. A
//! window's go by its sort keys, its partitions' rows never tied. A set
//! operation's go by the place of each first operand's row, each carried
//! through it after the columns it compares (`partitioned/merged.rs`).
//! A window whose rows nothing above reads in an order gives its
//! partitions' lists one after another instead (RULES.md D1245).

mod merged;

use std::sync::{Arc, Mutex, PoisonError};

use super::charged::{Taken, Tally, gather_rows};
use super::pipeline::Pipeline;
use super::probe::{PARTS, part_of};
use super::rows::morsel_rows;
use super::run::Morsels;
use super::{Held, Limit, PLACE_BITS};
use crate::db::State;
use crate::error::Result;
use crate::exec::Db;
use crate::exec::{HeldRows, RowIter, Runner, TransitionRows, broken, execute};
use crate::logical::SortKey;
use crate::physical::Plan;
use crate::settings::{MEMORY_WORK_BYTES, SPILL_BATCH_BYTES, batch_bytes};
use crate::spill::{ListSpace, norm_row};
use crate::storage::Row;
use crate::txn::TxId;
use crate::value::{Decimal, Value};
use merged::Merged;

/// The rows of each partition, held in lists that spill.
type Parts = Vec<HeldRows<Row>>;

/// The key of a row a stream's rows are split by, if it has one.
type Keying = Box<dyn Fn(&Row) -> Option<Row> + Send + Sync>;

/// A morsel's rows by partition, and the width of its rows before a
/// place, if it has one.
type MorselParts = (Vec<Vec<Row>>, Option<usize>);

/// \[DESIGN\] (RULES.md D1463) What a thread made of a morsel: its rows
/// by partition, with the bytes they hold of the grant, or, past the
/// grant, the rows it gathered, charged no more, and the rest of the
/// morsel's read, for the statement's thread to read on.
enum Split {
    Whole(MorselParts, usize),
    Past(Vec<Row>, RowIter),
}

/// [ISO/IEC 9075-2:2023 §7.15] The rows of the window `plan`, over a sort
/// of a stream by its partitioning, each partition's window functions run
/// on a thread of up to `degree`. Where the window runs over batches
/// (RULES.md D560), its whole partitions are computed on the threads by
/// it instead, its rows never split one by one. That reads its stream
/// whole on one thread, so a part spread to members of its group is split
/// by morsels instead, some read there (RULES.md D1514).
///
/// # Errors
///
/// As reading the stream fails.
pub(super) fn windowed(plan: &Plan, (db, tx): (&Db, TxId), degree: usize) -> Result<Held<RowIter>> {
    let Plan::Window { window, detail, ordered, .. } = plan else { return Err(broken("not a window run in parallel")) };
    let by_batch = crate::exec::window::admits_batches(window) && crate::exec::batch::reads_by_batch(&window.input, db);
    if crate::exec::batched(db) && db.spread().members == 0 && by_batch {
        let batches = crate::exec::window::window_batches_on(plan.clone(), (db, tx), degree)?;
        return Ok(Held::Kept(Box::new(batches.flat_map(|kept| match kept {
            Ok((batch, _)) => crate::exec::sort::rows_of_batches(&[batch]).into_iter().map(Ok).collect::<Vec<_>>(),
            Err(e) => vec![Err(e)],
        }))));
    }
    let Plan::Sort { keys, input, watch, .. } = &window.input else { return Err(broken("a window run in parallel reads no sort")) };
    let columns = window.partition.clone();
    let key = move |row: &Row| columns.iter().map(|&c| row.get(c).cloned()).collect();
    let limit = Limit::of(db);
    let Held::Kept((parts, _)) = split(input, (db, tx, degree), (key, false), (&limit, limit.most()))? else { return Ok(Held::GaveWay) };
    let (shape, detail, keys) = (Arc::new(window.with_input(|_| ())), detail.clone(), keys.clone());
    let (sort_keys, watch) = (keys.clone(), watch.clone());
    let each = move |rows: TransitionRows| {
        let sorted = Plan::Sort {
            keys: sort_keys.clone(),
            detail: String::new(),
            input: Box::new(Plan::Transition { rows }),
            most: None,
            watch: watch.clone(),
        };
        Plan::Window { window: Box::new(shape.with_input(|()| sorted)), detail: detail.clone(), est: 0.0_f64, ordered: true }
    };
    let outs = per_part(parts, (db, tx, degree), (each, limit.most()))?;
    // Read in no order above, the partitions' lists come one after another.
    if !*ordered {
        return Ok(Held::Kept(limit.keeping(Box::new(outs.into_iter().flat_map(IntoIterator::into_iter)))));
    }
    Ok(Held::Kept(limit.keeping(Box::new(Merged::of(outs, &keys)?))))
}

/// [ISO/IEC 9075:1992 §7.10 GR1b] The rows of EXCEPT or INTERSECT, `plan`,
/// of streams, each partition of the rows of its compared columns run on a
/// thread of up to `degree`.
///
/// # Errors
///
/// As reading the operands fails.
pub(super) fn set_operation(plan: &Plan, (db, tx): (&Db, TxId), degree: usize) -> Result<Held<RowIter>> {
    let Plan::SetOp { op, all, compared, left, right, .. } = plan else { return Err(broken("not a set operation run in parallel")) };
    let n = *compared;
    let key = move |row: &Row| Some(row.get(..n.unwrap_or(row.len()).min(row.len()))?.to_vec());
    // One grant, half of it each operand's.
    let limit = Limit::of(db);
    let half = limit.most() >> 1_u32;
    let Held::Kept((rights, _)) = split(right, (db, tx, degree), (key, false), (&limit, half))? else { return Ok(Held::GaveWay) };
    let Held::Kept((parts, width)) = split(left, (db, tx, degree), (key, true), (&limit, half))? else { return Ok(Held::GaveWay) };
    // Of no row of the first operand none is kept.
    let Some(width) = width else { return Ok(Held::Kept(Box::new(std::iter::empty()))) };
    let (op, all, compared_of) = (*op, *all, Some(n.unwrap_or(width)));
    let rights: Arc<Vec<Mutex<Option<HeldRows<Row>>>>> = Arc::new(rights.into_iter().map(|r| Mutex::new(Some(r))).collect());
    let each = move |rows: TransitionRows, p: usize| {
        let taken = rights.get(p).and_then(|r| r.lock().unwrap_or_else(PoisonError::into_inner).take());
        let built = Box::new(Plan::Transition { rows: TransitionRows::with(taken.unwrap_or_else(|| HeldRows::new(ListSpace::default()))) });
        Plan::SetOp { op, all, compared: compared_of, left: Box::new(Plan::Transition { rows }), right: built, est: 0.0_f64 }
    };
    let outs = per_part_numbered(parts, (db, tx, degree), (each, limit.most()))?;
    let place = SortKey::new(width, crate::value::SortOrder::of(false, None));
    let rows = Merged::of(outs, &[place])?.map(move |row| {
        row.map(|mut row| {
            row.truncate(width);
            row
        })
    });
    Ok(Held::Kept(limit.keeping(Box::new(rows))))
}

/// A list of `share` bytes of `db`'s work areas.
fn space(db: &State, share: usize) -> ListSpace {
    ListSpace {
        limit: share,
        batch: batch_bytes(db.settings.get(SPILL_BATCH_BYTES)),
        areas: Some(Arc::clone(&db.work)),
        types: db.types.clone(),
    }
}

/// The rows of the stream `input`, read by morsels on up to `degree`
/// threads, split into partitions by `key` of each, a row of none in the
/// first, each followed by its place among the stream's rows if
/// `numbered`, and the width of its rows before it, if it has one. They are held
/// in `bytes` of `limit`'s grant, operands it builds within it, each
/// morsel's rows charged to it as they are split. Of a morsel that
/// outgrows it, the rows its thread gathered and then the rest of its
/// read are read on by the statement's thread, each row put in its
/// partition's list as it is read, so no morsel is read twice (RULES.md
/// D1150, D1463). It gives way if a table cannot be split.
fn split(
    input: &Plan,
    (db, tx, degree): (&Db, TxId, usize),
    (key, numbered): (impl Fn(&Row) -> Option<Row> + Send + Sync + 'static, bool),
    (limit, bytes): (&Limit, usize),
) -> Result<Held<(Parts, Option<usize>)>> {
    let Held::Kept(pipeline) = Pipeline::of(input, (db, tx), limit)? else { return Ok(Held::GaveWay) };
    let pipeline = pipeline.spread(input, (db, tx), degree);
    let (pipeline, db_for, within) = (Arc::new(pipeline), db.clone(), limit.clone());
    let count = pipeline.count();
    let how: Arc<Splitting> = Arc::new(Splitting { key: Box::new(key), seed: db.functions.seed().clone(), numbered });
    let making = Arc::clone(&how);
    let work = Box::new(move |m: usize| morsel_parts(&pipeline, m, (&db_for, tx), &making, &within));
    let share = bytes.checked_div(PARTS).unwrap_or_default().max(1);
    let mut held: Parts = (0..PARTS).map(|_| HeldRows::new(space(db, share))).collect();
    let mut width = None;
    for (m, made) in Morsels::start(db, tx, (count, degree), work).enumerate() {
        let ((parts, w), charged) = match made? {
            Split::Whole(parts, charged) => (parts, charged),
            Split::Past(gathered, rest) => {
                read_on(&mut held, gathered.into_iter().map(Ok).chain(rest), (&how, m), &mut width)?;
                continue;
            }
        };
        width = width.or(w);
        for (list, rows) in held.iter_mut().zip(parts) {
            for row in rows {
                list.push(row)?;
            }
        }
        limit.give(charged);
    }
    Ok(Held::Kept((held, width)))
}

/// How a stream's rows are split into partitions. That is by the key of each, the
/// partition of its normal form hashed by the query's seed, each followed
/// by its place among the stream's rows if numbered.
struct Splitting {
    key: Keying,
    seed: crate::exec::Seed,
    numbered: bool,
}

impl Splitting {
    /// The partition of `row`, at `place` of morsel `m`, and the row.
    fn placed(&self, mut row: Row, (m, place): (usize, i128)) -> (usize, Row) {
        let p = (self.key)(&row).map_or(0, |k| part_of(&norm_row(&k), &self.seed));
        if self.numbered {
            let base = i128::try_from(m).unwrap_or(i128::MAX).checked_shl(PLACE_BITS).unwrap_or(i128::MAX);
            row.push(Value::Exact(Decimal::new(base.saturating_add(place), 0)));
        }
        (p, row)
    }
}

/// Puts each row of `rows`, morsel `m`'s from its first, in its
/// partition's list of `held` as `how` says, noting its width in `width`.
///
/// # Errors
///
/// As reading a row or a list spilling fails.
fn read_on(
    held: &mut Parts,
    rows: impl Iterator<Item = Result<Row>>,
    (how, m): (&Splitting, usize),
    width: &mut Option<usize>,
) -> Result<()> {
    for (place, row) in (0_i128..).zip(rows) {
        let row = row?;
        *width = width.or(Some(row.len()));
        let (p, row) = how.placed(row, (m, place));
        held.get_mut(p).ok_or_else(|| broken("a partition of a parallel query is missing"))?.push(row)?;
    }
    Ok(())
}

/// The rows of morsel `m` of `pipeline`, split into partitions as `how`
/// says, charged to `limit` as they are gathered, and the width of its
/// rows before a place, if it has one; or, once they outgrow the grant,
/// the rows gathered and the rest of the morsel's read.
///
/// # Errors
///
/// As reading the morsel fails.
fn morsel_parts(pipeline: &Arc<Pipeline>, m: usize, (db, tx): (&Db, TxId), how: &Splitting, limit: &Limit) -> Result<Split> {
    let tally = Tally::of(limit);
    let (rows, rest) = gather_rows(morsel_rows(pipeline, m, Runner::new(db, tx))?, &tally)?;
    // Past the grant, what it was charged is given back.
    let charged = match tally.taken(()) {
        Taken::Whole((), charged) => charged,
        Taken::Past => return Ok(Split::Past(rows, rest)),
    };
    let mut parts: Vec<Vec<Row>> = (0..PARTS).map(|_| Vec::new()).collect();
    let mut width = None;
    for (place, row) in (0_i128..).zip(rows) {
        width = width.or(Some(row.len()));
        let (p, row) = how.placed(row, (m, place));
        parts.get_mut(p).ok_or_else(|| broken("a partition of a parallel query is missing"))?.push(row);
    }
    Ok(Split::Whole((parts, width), charged))
}

/// Runs the plan `each` makes of each partition's rows on a thread of up to
/// `degree`, each in a share of `bytes`. It gives their rows, by partition,
/// each partition's held in a list of its share of `bytes` that spills.
fn per_part(
    parts: Parts,
    (db, tx, degree): (&Db, TxId, usize),
    (each, bytes): (impl Fn(TransitionRows) -> Plan + Send + Sync + 'static, usize),
) -> Result<Parts> {
    per_part_numbered(parts, (db, tx, degree), (move |rows, _| each(rows), bytes))
}

/// As `per_part`, `each` told the partition's number.
fn per_part_numbered(
    parts: Parts,
    (db, tx, degree): (&Db, TxId, usize),
    (each, bytes): (impl Fn(TransitionRows, usize) -> Plan + Send + Sync + 'static, usize),
) -> Result<Parts> {
    let shared = shared(db, bytes.checked_div(degree.max(1)).unwrap_or_default().max(1));
    let (share, db_for) = (bytes.checked_div(PARTS).unwrap_or_default().max(1), db.clone());
    let parts: Arc<Vec<Mutex<Option<HeldRows<Row>>>>> = Arc::new(parts.into_iter().map(|p| Mutex::new(Some(p))).collect());
    let work = Box::new(move |p: usize| {
        let rows = parts
            .get(p)
            .and_then(|r| r.lock().unwrap_or_else(PoisonError::into_inner).take())
            .ok_or_else(|| broken("a partition run twice"))?;
        let mut out = HeldRows::new(space(&db_for, share));
        for row in execute(each(TransitionRows::with(rows), p), &shared, tx) {
            out.push(row?)?;
        }
        Ok(out)
    });
    Morsels::start(db, tx, (PARTS, degree), work).collect()
}

/// A copy of `db` whose operators are each granted `work` bytes of the
/// statement's grant, not of the budget again, for a part of a statement
/// run beside others in its grant (RULES.md D298).
fn shared(db: &Db, work: usize) -> Db {
    let mut copy = State::clone(db);
    copy.work = Arc::new(db.work.covered());
    copy.settings.set_key(MEMORY_WORK_BYTES, Value::Exact(Decimal::new(i128::try_from(work).unwrap_or(i128::MAX), 0)));
    db.in_state(Arc::new(copy))
}
