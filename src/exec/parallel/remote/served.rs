//! \[EXTENSION\] (RULES.md D1514, D1519) The morsels a member runs of a
//! part another member asked of it. They run on the member's own pool in
//! their order, on as many threads as it gives the part. Each tells the
//! asker it began, gives its rows a batch at a time, and ends with what its
//! counted steps counted, then the rows the part's scans read so far
//! (RULES.md D2645), then the CPU time the morsel took if known (RULES.md
//! D3579), or with the error it failed with. A thread of the
//! link takes in what the asker says meanwhile. A morsel it takes back to
//! read itself is skipped if it has not begun, and each one released lets
//! the run go one further. So the run leads the asker by at most twice its
//! threads past those it released, and what the asker holds of the
//! member's is bounded (RULES.md D1155). The link lost, the run is canceled
//! and ends at its morsels' next row.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use super::super::run::{Morsels, window};
use super::LOOK;
use crate::db::State;
use crate::error::{Code, Result, SqlError};
use crate::exec::parallel::{CutPart, Recounts};
use crate::parts::PartLink;
use crate::parts::wire::Message;
use crate::physical::Count;
use crate::storage::BATCH_ROWS;
use crate::storage::Row;
use crate::txn::{Stop, TxId};
use crate::value::Value;
use crate::value::lob::{Lob, Part};

/// \[EXTENSION\] The count of the rows the part's scan reads on this
/// member, given it as the part began (RULES.md D2645).
type Read = Count;

/// What the link's thread and the run share.
#[derive(Default)]
struct Told {
    /// The morsels taken back by the asker, by their numbers in the part.
    skipped: Mutex<HashSet<u32>>,
    /// How many morsels the asker released.
    released: Mutex<usize>,
    /// Woken as one is released or the run ends.
    moved: Condvar,
    /// Set once the link is lost or the run is done.
    ended: AtomicBool,
}

impl Told {
    /// The morsels released, a poisoned lock read as it is.
    fn released(&self) -> std::sync::MutexGuard<'_, usize> {
        self.released.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// \[EXTENSION\] Runs the morsels `morsels` of `part`, a part `tx` of `db`
/// reads, on `workers` threads, telling `link` of each, until every one
/// is done or skipped or the link is lost. `stop` cancels `tx`.
///
/// # Errors
///
/// SQLCODE -918 if the run's thread cannot be started.
pub(crate) fn served(
    db: &State,
    (part, tx, stop, read): (CutPart, TxId, &Stop, Read),
    (morsels, workers): (&[u32], usize),
    link: &Arc<dyn PartLink>,
) -> Result<()> {
    let told = Arc::new(Told::default());
    let part = Arc::new(part);
    let here = || {
        while !told.ended.load(Ordering::Acquire) {
            match link.recv(LOOK).map(|m| m.map(|bytes| Message::decode(&bytes))) {
                Ok(None) => {}
                Ok(Some(Ok(Message::Release(m)))) => {
                    told.skipped.lock().unwrap_or_else(PoisonError::into_inner).insert(m);
                    let mut released = told.released();
                    *released = released.saturating_add(1);
                    drop(released);
                    told.moved.notify_all();
                }
                // Anything else, or the link lost, ends the part.
                Ok(Some(_)) | Err(_) => {
                    told.ended.store(true, Ordering::Release);
                    told.moved.notify_all();
                    stop.cancel();
                }
            }
        }
    };
    crate::threads::beside("served", || run(db, (&part, tx, &read), (morsels, workers), link, &told), here)
}

/// Runs the morsels, as `served` says, and marks `told` ended once done.
fn run(
    db: &State,
    (part, tx, read): (&Arc<CutPart>, TxId, &Read),
    (morsels, workers): (&[u32], usize),
    link: &Arc<dyn PartLink>,
    told: &Arc<Told>,
) {
    // [EXTENSION] It serves this database alone while the part runs (RULES.md D3570).
    let _clocked = db.jobs.workers().clocks().clocked();
    let (asked, at) = (Arc::new(morsels.to_vec()), window(workers));
    // A part with no counted step is read as it is, not copied a morsel.
    let counting = part.recounted().1.iter().flatten().any(Option::is_some);
    let work = {
        let (part, link, told, asked) = (Arc::clone(part), Arc::clone(link), Arc::clone(told), Arc::clone(&asked));
        let read = read.clone();
        Box::new(move |k: usize| -> Result<()> {
            let Some(&m) = asked.get(k) else { return Ok(()) };
            if told.skipped.lock().unwrap_or_else(PoisonError::into_inner).contains(&m) {
                return Ok(());
            }
            // A send failing is the link lost, which its thread finds.
            drop(link.send(Message::Started(m).encode()));
            let began = crate::threads::meter::cpu_nanos();
            let (mut counts, failed) = if counting {
                let (copy, recounts) = part.recounted();
                morsel((&copy, recounts), m, &link)
            } else {
                morsel((&part, Vec::new()), m, &link)
            };
            counts.push(read.rows());
            // [EXTENSION] Then the CPU it took here, if known, which the asker
            // counts as its database's (RULES.md D3579).
            counts.extend(began.and_then(|b| crate::threads::meter::cpu_nanos().map(|n| n.saturating_sub(b))));
            // [DESIGN] A tally goes beside the rows, not among them (RULES.md D1580).
            let tally = usize::try_from(m).ok().and_then(|n| part.tally(n));
            drop(link.send(Message::Done(m, counts, tally, failed).encode()));
            Ok(())
        })
    };
    let mut results = Morsels::start(db, tx, (asked.len(), workers.max(1)), work);
    for k in 0..asked.len() {
        // The run goes no further than the window past those released.
        let mut released = told.released();
        while k >= released.saturating_add(at) && !told.ended.load(Ordering::Acquire) {
            released = told.moved.wait_timeout(released, LOOK).unwrap_or_else(PoisonError::into_inner).0;
        }
        drop(released);
        if told.ended.load(Ordering::Acquire) || results.next().is_none() {
            break;
        }
    }
    drop(results);
    told.ended.store(true, Ordering::Release);
}

/// Reads morsel `m` of `part`, its rows sent on `link` a batch at a time.
/// It gives what each counted step of `recounts` counted, of every branch
/// in order, and the error it failed with, if any.
fn morsel((part, recounts): (&CutPart, Recounts), m: u32, link: &Arc<dyn PartLink>) -> (Vec<u64>, Option<SqlError>) {
    let n = usize::try_from(m).unwrap_or(usize::MAX);
    let mut failed = None;
    match part.morsel(n) {
        Ok(rows) => {
            let mut batch: Vec<Row> = Vec::new();
            for row in rows {
                match row.and_then(held) {
                    Ok(row) => batch.push(row),
                    Err(e) => {
                        failed = Some(e);
                        break;
                    }
                }
                if batch.len() >= BATCH_ROWS {
                    drop(link.send(Message::Rows(m, std::mem::take(&mut batch)).encode()));
                }
            }
            if failed.is_none() && !batch.is_empty() {
                drop(link.send(Message::Rows(m, batch).encode()));
            }
        }
        Err(e) => failed = Some(e),
    }
    let counts = recounts.into_iter().flatten().flatten().map(|c| c.rows()).collect();
    (counts, failed)
}

/// `row` with each large object held in it whole, as the asker reads none
/// of this member's stores. One inside an array, a multiset, a row or a
/// structured value is refused, which has the asker read the morsel itself.
///
/// # Errors
///
/// As reading a large object fails, and SQLCODE -900 of one held inside
/// another value.
fn held(row: Row) -> Result<Row> {
    row.into_iter().map(held_value).collect()
}

/// `v` held whole, as `held` says.
fn held_value(v: Value) -> Result<Value> {
    if let Value::Lob(l) = &v {
        if l.inline().is_some() {
            return Ok(v);
        }
        let bytes = l.bounded(u64::MAX)?.unwrap_or_default();
        return Ok(Value::Lob(Lob::of_parts(l.kind(), vec![Part::Inline(Arc::from(bytes), l.chars())])));
    }
    if crate::value::any_lob(std::slice::from_ref(&v))? {
        return Err(SqlError::new(
            Code::Unsupported,
            "[EXTENSION] a large object held inside another value is read by the member that asked the part",
        ));
    }
    Ok(v)
}
