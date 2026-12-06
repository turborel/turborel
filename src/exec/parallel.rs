//! \[DESIGN\] Morsel-driven parallel execution (RULES.md D290 to D299), as
//! Leis, Boncz, Kemper and Neumann describe it in "Morsel-Driven
//! Parallelism: A NUMA-Aware Query Evaluation Framework for the Many-Core
//! Age" (2014). A part of a plan the planner marked (`physical/parallel.rs`)
//! runs on the database's workers (`threads/pool.rs`) and the statement's
//! own thread. A pipeline's tables are split into morsels, each morsel
//! taken through the pipeline's steps by whichever thread takes it
//! (`parallel/pipeline.rs`). The operator ending the pipeline, if any, is
//! made of each morsel's part, then of each partition's, on the threads
//! too. It may be a grouping or DISTINCT (`parallel/grouped.rs`), a sort
//! (`parallel/sorted.rs`), window functions, EXCEPT and INTERSECT
//! (`parallel/partitioned.rs`), and a hash join's built operand
//! (`parallel/probe.rs`). No operator passes rows to another between
//! threads, as a morsel's rows go through its pipeline on one.
//!
//! Every part gives the rows the plan alone gives, in its order. A
//! pipeline gives its morsels in the order of their numbers, an operator its
//! groups or rows by their first row's or their keys' order, so a statement's
//! result does not depend on its degree. Every thread reads as the
//! statement's transaction does, in its snapshot and with its own writes
//! (RULES.md D29). Each morsel looks at its cancellation (RULES.md D44).
//! The first error in the order of the rows is the one raised, and none
//! after it is read. A part holds no more than one work grant, split among
//! its partitions (RULES.md D38, D298). A sort that would hold more spills
//! its runs, and a window's or a set operation's partition its rows. A
//! grouping or a join's built operand that would hold more gives way to
//! the plan run alone, which spills, reading its rows again in the
//! statement's snapshot, as does a part of a table its engine cannot
//! split.

mod batched;
mod batches;
mod build;
mod charged;
mod cut;
mod each;
mod grouped;
mod held;
mod indexed;
mod listed;
mod looped;
mod nearest;
mod partitioned;
mod passes;
mod pipeline;
mod probe;
mod remote;
mod rounds;
mod rows;
mod run;
mod sorted;
mod spanned;
mod tallied;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) use self::batches::streamed_batches;
use self::charged::{Ahead, Flow, whole_rows};
pub use self::cut::{CutPart, Recounts};
pub(super) use self::each::each_morsel;
pub(super) use self::grouped::grouped_batches;
pub(super) use self::held::{Left, held_left};
pub(super) use self::looped::{loop_degree, looped};
pub(super) use self::passes::Placed as KeptParts;
use self::pipeline::Pipeline;
pub(crate) use self::pipeline::{constants, settled};
pub(super) use self::probe::pipelined;
pub(crate) use self::remote::{served, source as part_source};
pub(crate) use self::run::{Lead, Morsels, Work, window as morsel_window};
use super::{RowIter, Runner, broken, execute, failed};
use crate::db::State;
use crate::error::Result;
use crate::exec::Db;
use crate::physical::{Parallel, Plan};
use crate::settings::{EXECUTOR_MORSEL_ROWS, MEMORY_WORK_BYTES, work_bytes};
use crate::spill::Grant;
use crate::storage::Row;
use crate::txn::{Stop, TxId};

/// \[DESIGN\] The low bits of a row's number its place in its morsel
/// takes, its morsel's number above them, more than any morsel's rows
/// need. A partitioned part's rows and a grouping's groups are numbered
/// so, and merge into the order the plan run alone gives them.
const PLACE_BITS: u32 = 32;

/// What a part holds, or that it gave way to the plan run alone.
pub(in crate::exec) enum Held<T> {
    Kept(T),
    GaveWay,
}

/// \[DESIGN\] The bytes a part holds, charged to one work grant of the
/// statement's (RULES.md D38, D298), shared by the threads charging it.
/// A copy charges the same grant, so each thread reading a morsel holds
/// one (`parallel/charged.rs`).
#[derive(Clone)]
struct Limit {
    most: usize,
    held: Arc<AtomicUsize>,
    grant: Arc<Grant>,
}

impl Limit {
    /// A work grant of `db`'s budget, of up to MEMORY.WORK_BYTES.
    fn of(db: &State) -> Limit {
        let grant = db.work.grant(work_bytes(db.settings.get(MEMORY_WORK_BYTES)));
        Limit { most: grant.bytes(), held: Arc::new(AtomicUsize::new(0)), grant }
    }

    /// The grant `grant`, an operator's work area's, charged anew.
    fn of_grant(grant: Arc<Grant>) -> Limit {
        Limit { most: grant.bytes(), held: Arc::new(AtomicUsize::new(0)), grant }
    }

    /// Its bytes.
    fn most(&self) -> usize {
        self.most
    }

    /// Charges `bytes`, and returns whether they fit.
    fn take(&self, bytes: usize) -> bool {
        let held = self.held.fetch_add(bytes, Ordering::AcqRel).saturating_add(bytes);
        held <= self.most
    }

    /// Gives back `bytes` it was charged that are not held any more.
    fn give(&self, bytes: usize) {
        let mut seen = self.held.load(Ordering::Acquire);
        while let Err(now) = self.held.compare_exchange_weak(seen, seen.saturating_sub(bytes), Ordering::AcqRel, Ordering::Acquire) {
            seen = now;
        }
    }

    /// What it holds.
    fn held(&self) -> usize {
        self.held.load(Ordering::Acquire)
    }

    /// Whether what it held before a part's morsels, `from`, and the
    /// `grown` bytes of the `done` morsels of `count` its reader has taken,
    /// counted as much again for each morsel left, would fit. So a part that
    /// will pass its grant gives way after its first morsels, not after its
    /// last. The bytes of morsels gathered ahead of the reader are not
    /// counted, as how many there are depends on how fast each thread is
    /// (RULES.md D1155).
    fn on_course(&self, (from, grown): (usize, usize), (done, count): (usize, usize)) -> bool {
        from.saturating_add(grown.saturating_mul(count).checked_div(done).unwrap_or(grown)) <= self.most
    }

    /// `rows`, its grant held until they are dropped.
    fn keeping(&self, rows: RowIter) -> RowIter {
        let grant = Arc::clone(&self.grant);
        Box::new(rows.inspect(move |_| {
            let _held = &grant;
        }))
    }
}

/// A part run in parallel, giving its rows or that it gave way.
type Runs = fn(&Plan, (&Db, TxId), usize) -> Result<Held<RowIter>>;

/// The rows of `plan`, a part run in parallel, read as `tx` sees them. Of
/// one that gave way they are those of its plan run alone. Never inlined into
/// `execute`, whose frame every level of a plan adds to the stack
/// (RULES.md R-CF-6).
#[inline(never)]
pub(super) fn parallel(plan: Plan, db: &Db, tx: TxId) -> RowIter {
    let Plan::Parallel(p) = plan else { return failed(broken("a part run in parallel is not one")) };
    let Parallel { degree, input, spread } = *p;
    // [EXTENSION] the operator at its top counted as the part's rows (RULES.md D378).
    if let Plan::Counted(c) = input {
        let part = |top| parallel(Plan::Parallel(Box::new(Parallel { degree, input: top, spread })), db, tx);
        return super::counted::through(*c, db, part);
    }
    // [EXTENSION] its pipeline spread to members of its group (RULES.md D1518).
    let db = &db.spread_as(spread);
    let run: Runs = if grouped::is_one(&input) {
        grouped::grouped
    } else if matches!(input, Plan::Sort { .. }) {
        sorted::sorted
    } else if matches!(input, Plan::Window { .. }) {
        partitioned::windowed
    } else if matches!(input, Plan::SetOp { .. }) {
        partitioned::set_operation
    } else if matches!(input, Plan::Nearest(_)) {
        nearest::run
    } else {
        streamed
    };
    match run(&input, (db, tx), degree) {
        Ok(Held::Kept(rows)) => rows,
        Ok(Held::GaveWay) => execute(input, db, tx),
        Err(e) => failed(e),
    }
}

/// \[DESIGN\] (RULES.md D1124) The first rows a sort by `keys` asks,
/// `most` of them, of `input`, if that is a grouping by hash run in
/// parallel, or a projection of columns over one, and no peers are asked.
/// Each partition's thread takes its first rows from its table's columns, and
/// the statement's thread sorts those (`grouped/top.rs`). A part that
/// gives way is grouped alone, its rows projected and sorted. None of any
/// other input, which the sort reads as it does.
pub(super) fn top_groups(
    (keys, most): (&[crate::logical::SortKey], crate::logical::Most),
    input: &Plan,
    db: &Db,
    tx: TxId,
) -> Option<RowIter> {
    let (top, grouping, degree) = grouped::Top::of((keys, most), input, (db, tx))?;
    let top = Arc::new(top);
    // Under an analyzed plan's counts as under none (RULES.md D1254).
    Some(grouped::Top::counted(&top, || match grouped::grouped_asked(grouping, (db, tx, degree), &[], Some(&top)) {
        Ok(Held::Kept(rows)) => rows,
        Ok(Held::GaveWay) => top.of_rows(execute(grouping.clone(), db, tx)),
        Err(e) => failed(e),
    }))
}

/// The rows of the stream `plan`, its morsels taken by up to `degree`
/// threads, given in order. Each morsel's are gathered within the part's
/// grant, or read by the reader as it is given if it outgrows it
/// (`parallel/charged.rs`, RULES.md D1150).
fn streamed(plan: &Plan, (db, tx): (&Db, TxId), degree: usize) -> Result<Held<RowIter>> {
    let limit = Limit::of(db);
    let Held::Kept(pipeline) = Pipeline::of(plan, (db, tx), &limit)? else { return Ok(Held::GaveWay) };
    Ok(Held::Kept(flowed(pipeline, plan, (db, tx), (degree, &limit))))
}

/// The rows of `pipeline`, of the stream `plan`, spread if the part
/// spreads, its morsels taken by up to `degree` threads within `limit`,
/// given in order, as `streamed` says.
fn flowed(pipeline: Pipeline, plan: &Plan, (db, tx): (&Db, TxId), (degree, limit): (usize, &Limit)) -> RowIter {
    let ahead = Ahead::of(degree, db.settings.count(EXECUTOR_MORSEL_ROWS));
    let pipeline = pipeline.spread(plan, (db, tx), degree);
    let (pipeline, db_for, within) = (Arc::new(pipeline), db.clone(), (limit.clone(), ahead.clone()));
    let count = pipeline.count();
    let work =
        Box::new(move |m: usize| whole_rows(pipeline.morsel_rows(m, (&db_for, tx), Runner::new(&db_for, tx))?, (&within.0, &within.1)));
    let morsels = Morsels::start(db, tx, (count, degree), work);
    Box::new(Flow::of_rows(morsels, (limit, &ahead), db.tx.stop_of(tx)))
}

/// Rows given a morsel's at a time, in order, the statement's
/// cancellation looked at as each morsel's are taken up (RULES.md D44).
struct Streamed {
    morsels: Morsels<Vec<Row>>,
    rows: std::vec::IntoIter<Row>,
    stop: Option<Arc<Stop>>,
    ended: bool,
}

impl Streamed {
    /// The rows of `morsels`, for the statement of `tx`.
    fn of(db: &State, tx: TxId, morsels: Morsels<Vec<Row>>) -> Streamed {
        Streamed { morsels, rows: Vec::new().into_iter(), stop: db.tx.stop_of(tx), ended: false }
    }
}

impl Iterator for Streamed {
    type Item = Result<Row>;

    fn next(&mut self) -> Option<Result<Row>> {
        loop {
            if let Some(row) = self.rows.next() {
                return Some(Ok(row));
            }
            if self.ended {
                return None;
            }
            let taken = self.stop.as_ref().map_or(Ok(()), |s| s.check()).and_then(|()| self.morsels.next().transpose());
            match taken {
                Ok(Some(rows)) => self.rows = rows.into_iter(),
                Ok(None) => return None,
                Err(e) => {
                    // A failed morsel ends its run, so a cursor cut short stays
                    // failed.
                    self.ended = true;
                    return Some(Err(e));
                }
            }
        }
    }
}

// Unit tests of whether a part will pass its grant (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::Limit;
    use crate::db::Database;
    use crate::exec::Db;

    /// Verifies: [DESIGN] (RULES.md D1155) Whether a part will pass its grant is
    /// told by the morsels its reader has taken. Morsels gathered ahead of it,
    /// all charged, do not count as the first read one's, while the read ones,
    /// of which the rest would pass the grant, do.
    ///
    /// Decision: the morsels read would fit, or not, and others are held,
    /// or not.
    #[test]
    fn a_part_is_on_course_by_the_morsels_read() {
        let db = Database::new();
        let limit = Limit::of(&Db::from(db.snapshot().unwrap()));
        let each = limit.most().div_euclid(100);
        assert!(limit.on_course((0, each), (1, 50)), "fifty morsels are half the grant");
        assert!(!limit.on_course((0, each), (1, 200)), "two hundred are twice it");
        // Sixteen more gathered ahead of the reader, held but not read.
        assert!(limit.take(each.saturating_mul(17)), "they fit");
        assert!(limit.on_course((0, each), (1, 50)), "those ahead are not the first's");
        assert!(!limit.on_course((0, each), (1, 200)), "the ones read still say so");
        assert!(!limit.on_course((limit.most(), each), (1, 1)), "what it held before counts");
    }
}
