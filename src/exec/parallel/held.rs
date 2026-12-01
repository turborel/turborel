//! \[DESIGN\] (RULES.md D1115) The left operand of a semi join or an
//! antijoin that builds its left (`batch/joined/semi/marked.rs`), a
//! pipeline run in parallel, held by the threads that read it. Each
//! morsel's kept rows are gathered into one batch by the thread that
//! read them, the morsels' batches are taken in the order of their
//! numbers, so the rows are held in the order the part alone gives them,
//! and they are put in their table by those threads too
//! (`parallel/build.rs`, RULES.md D1080).
//!
//! A morsel's rows are charged to the join's work grant as they are
//! gathered (`parallel/charged.rs`, RULES.md D1150). Once a morsel
//! outgrows the grant, or the rows taken are on course to, the batches
//! taken are given on, then the rest in order. Of a morsel past the
//! grant, what its thread gathered is given on and then the rest of its
//! read, read by the statement's thread a batch at a time, so the join
//! that builds its right reads every row of the left once, and no morsel
//! is read twice (RULES.md D1462). The first
//! morsel that fails, in the order of their numbers, is the error raised,
//! after the rows before it are taken (RULES.md D15). A pipeline whose
//! morsels are not read by batch, or whose batches hold other columns
//! than the plan's, gives way before any morsel is read.

use std::sync::Arc;

use super::build::{Crew, shared};
use super::charged::{Taken, Tally, gather_batches};
use super::pipeline::Pipeline;
use super::run::Morsels;
use super::{Held, Limit};
use crate::error::Result;
use crate::exec::Db;
use crate::exec::batch::{Batches, Kept, SharedTable, TABLE_ROW_BYTES, Told};
use crate::physical::{JoinKey, Plan};
use crate::spill::Grant;
use crate::storage::Batch;
use crate::txn::TxId;

/// A left operand read by its morsels. It is held in its table, or, past
/// the work area, its batches, those read first.
pub(in crate::exec) enum Left {
    Held(Box<SharedTable>),
    Rest(Batches),
}

/// \[DESIGN\] (RULES.md D1462) What a thread made of a morsel of a left
/// operand: all of it in one batch, with the bytes it holds of the grant,
/// or, past the grant, the batches it gathered, charged no more, and the
/// rest of the morsel's read, for the statement's thread to read on.
enum Read {
    Whole(Batch, usize),
    Past(Vec<Kept>, Batches),
}

/// The morsels of a left operand not yet taken, each by its number.
type Taking = Box<dyn Iterator<Item = (usize, Result<Read>)> + Send>;

/// The pipeline `plan`, read by its morsels on up to `degree` threads,
/// its scans told the runtime filters `told`, its batches holding the
/// columns and rows' width of `layout`. It is held in a table on `keys` while
/// its rows fit `grant`, a key's right column the held column it is
/// hashed on. Given way, no morsel read, as the module says.
///
/// # Errors
///
/// As splitting the pipeline, reading a morsel or building the table
/// fails.
pub(in crate::exec) fn held_left(
    plan: &Plan,
    (db, tx): (&Db, TxId),
    (degree, told, layout): (usize, &[Told], &(Vec<usize>, usize)),
    (keys, grant): (&[JoinKey], Arc<Grant>),
) -> Result<Held<Left>> {
    let limit = Limit::of_grant(grant);
    // No probe of the join that told them follows in a morsel, so each
    // morsel judges them whole right after its scans (RULES.md D1063).
    let above: Vec<Told> = told.iter().cloned().map(Told::given_above).collect();
    let Held::Kept(pipeline) = Pipeline::told(plan, (db, tx), &limit, &above)? else { return Ok(Held::GaveWay) };
    let pipeline = pipeline.spread(plan, (db, tx), degree);
    if pipeline.batched.as_ref().is_none_or(|by| (&by.layout, by.width) != (&layout.0, layout.1)) {
        return Ok(Held::GaveWay);
    }
    let (vectors, count) = (layout.0.len(), pipeline.count());
    let (read, db_for, within) = (Arc::new(pipeline), db.clone(), limit.clone());
    let work = Box::new(move |m: usize| gathered(&read, m, (&db_for, tx), (vectors, &within)));
    let mut morsels: Taking = Box::new((0_usize..).zip(Morsels::start(db, tx, (count, degree), work)));
    let (mut parts, mut bytes) = (Vec::new(), 0_usize);
    while let Some((m, taken)) = morsels.next() {
        let (batch, held) = match taken? {
            Read::Whole(batch, held) => (batch, held),
            Read::Past(gathered, more) => {
                limit.give(bytes);
                return Ok(Held::Kept(Left::Rest(rest(parts, (Some((gathered, more)), morsels), &limit))));
            }
        };
        parts.push(batch);
        bytes = bytes.saturating_add(held);
        if !limit.on_course((0, bytes), (m.saturating_add(1), count)) {
            limit.give(bytes);
            return Ok(Held::Kept(Left::Rest(rest(parts, (None, morsels), &limit))));
        }
    }
    // A morsel of no rows may hold no vectors; of none at all, one batch
    // of no row holds the layout's.
    parts.retain(|b| b.rows > 0);
    if parts.is_empty() {
        parts.push(Batch::empty(vectors));
    }
    let table = shared(parts, (layout.0.clone(), layout.1), keys, Crew { db, tx, degree })?;
    Ok(Held::Kept(Left::Held(Box::new(table))))
}

/// Morsel `m` of `pipeline` gathered into a batch of `vectors` vectors,
/// charged to `limit` as it grows, then what it holds with its table's
/// share; or, once it outgrows the grant, what was gathered and the rest
/// of its read.
///
/// # Errors
///
/// As reading the morsel fails.
fn gathered(pipeline: &Pipeline, m: usize, (db, tx): (&Db, TxId), (vectors, limit): (usize, &Limit)) -> Result<Read> {
    let tally = Tally::of(limit);
    let (items, more) = gather_batches(pipeline.morsel_kept(m, (db, tx))?, &tally)?;
    if tally.past() {
        tally.given_up();
        return Ok(Read::Past(items, more));
    }
    let places = |(b, rows): Kept| {
        let places = crate::storage::sel::places_of(rows, b.rows);
        (b, places)
    };
    let parts: Vec<_> = items.into_iter().map(places).collect();
    let batch = if parts.is_empty() { Batch::empty(vectors) } else { Batch::joined(parts) };
    tally.settle(batch.bytes().saturating_add(batch.rows.saturating_mul(TABLE_ROW_BYTES)));
    Ok(match tally.taken(()) {
        Taken::Whole((), held) => Read::Whole(batch, held),
        Taken::Past => Read::Past(vec![(batch, None)], Box::new(std::iter::empty())),
    })
}

/// The batches `parts`, taken, then those of the morsel `past` the grant,
/// if any, gathered and the rest of its read, then of those left in
/// `morsels`, in order, each gathered whole having its bytes given back to
/// `limit` as it is given on, as what reads them holds them.
fn rest(parts: Vec<Batch>, (past, morsels): (Option<(Vec<Kept>, Batches)>, Taking), limit: &Limit) -> Batches {
    let limit = limit.clone();
    let given: Vec<Result<Kept>> = parts.into_iter().map(|part| Ok((part, None))).collect();
    let read_on = |(gathered, more): (Vec<Kept>, Batches)| -> Batches { Box::new(gathered.into_iter().map(Ok).chain(more)) };
    let past = past.into_iter().flat_map(read_on);
    let left = morsels.flat_map(move |(_, taken)| -> Batches {
        match taken {
            Ok(Read::Whole(batch, held)) => {
                limit.give(held);
                Box::new(std::iter::once(Ok((batch, None))))
            }
            Ok(Read::Past(gathered, more)) => read_on((gathered, more)),
            Err(e) => Box::new(std::iter::once(Err(e))),
        }
    });
    Box::new(given.into_iter().chain(past).chain(left))
}
