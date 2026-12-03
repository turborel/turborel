//! \[DESIGN\] (RULES.md D1580, D1579) An approximate read of the k nearest
//! run in parallel round by round, as its index searches it in rounds
//! (`index/rounds.rs`). Each round is a pipeline of the read cut a list a
//! morsel, its morsels taken by threads here and, past this node's
//! threads, by members of the replica group (RULES.md D1518), as any part
//! is. Each morsel gives its list's least candidates and its tally. The
//! first round is cut where the index cuts the read. After each, the
//! index says from the tallies whether its serial search stops within
//! the lists read or which lists the next round reads. Between rounds the
//! candidates held are cut to the W least, as the lists read so far all
//! come before the stop. At the stop, the least W of the lists before it,
//! by distance and then row, are the serial search's candidates, and the
//! read fetches, checks and measures them as it would its index's. So the
//! rows are those of the read alone. A round whose morsel declines, a
//! tally missing, candidates whose memory is refused, or fewer rows
//! qualifying than the read asks, has the read run alone, which then
//! searches wider as it would.

use std::sync::Arc;

use super::pipeline::Pipeline;
use super::{Held, Limit, flowed};
use crate::engine::ivf::Widened;
use crate::error::Result;
use crate::exec::nearest::{Candidate, candidate_of, gathered, is_declined};
use crate::exec::{Db, RowIter, broken, execute};
use crate::index::vector::CANDIDATE_BYTES;
use crate::index::{NearestQuery, NearestRounds};
use crate::memory::Reservation;
use crate::noted::Noted;
use crate::physical::Plan;
use crate::storage::{Cuts, Tally};
use crate::txn::{TxId, checked};

/// What the candidates held between rounds reserve their memory as.
const HELD: &str = "a nearest read's candidates between rounds";

/// The rows of the nearest read `plan`, searched in rounds by `rounds`,
/// each round's morsels taken by up to `degree` threads here and by
/// members. They are gathered as the first is asked for, so what the
/// rounds note is the asking operator's.
pub(super) fn run(plan: &Plan, (db, tx): (&Db, TxId), degree: usize, rounds: (Arc<dyn NearestRounds>, NearestQuery)) -> RowIter {
    let (plan, db) = (plan.clone(), db.clone());
    let mut rounds = Some(rounds);
    let mut given: Option<RowIter> = None;
    Box::new(std::iter::from_fn(move || {
        if let Some(rounds) = rounds.take() {
            let rows = gather(&plan, (&db, tx), degree, rounds).map(|kept| kept.unwrap_or_else(|| execute(plan.clone(), &db, tx)));
            given = Some(rows.unwrap_or_else(|e| Box::new(std::iter::once(Err(e)))));
        }
        given.as_mut()?.next()
    }))
}

/// The candidates of the rounds read so far and their lists' tallies,
/// their memory reserved.
struct Gathered {
    candidates: Vec<Candidate>,
    tallies: Vec<Tally>,
    held: Reservation,
}

impl Gathered {
    /// Cuts its candidates to the `wanted` least by distance and then row,
    /// of lists before `lists`. It returns whether their memory is had.
    fn cut(&mut self, wanted: usize, lists: usize) -> bool {
        self.candidates.retain(|&(_, _, place, _)| place < lists);
        self.candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        self.candidates.truncate(wanted);
        self.held.resize(self.candidates.len().saturating_mul(CANDIDATE_BYTES)).is_ok()
    }

    /// \[DESIGN\] (RULES.md D2790) Of candidates more than `kept`, a pool
    /// the search measures again decoded, keeps the `kept` least by their
    /// decoded distances and then row, at those distances, as the serial
    /// search gives them.
    fn settle(&mut self, kept: usize) {
        if kept >= self.candidates.len() {
            return;
        }
        self.candidates.iter_mut().for_each(|c| c.0 = c.3);
        self.candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        self.candidates.truncate(kept);
    }
}

/// \[DESIGN\] (RULES.md D1580) The rows of `plan`, searched in rounds as
/// the module says. None if it is to be run alone.
///
/// # Errors
///
/// The first error of a round's morsels but a part's declining, and of
/// the read of the candidates gathered.
fn gather(
    plan: &Plan,
    (db, tx): (&Db, TxId),
    degree: usize,
    (rounds, query): (Arc<dyn NearestRounds>, NearestQuery),
) -> Result<Option<RowIter>> {
    let Plan::Nearest(read) = plan else { return Err(broken("a nearest part is not a nearest read")) };
    let Ok(held) = db.memory.reserve(0, HELD) else { return Ok(None) };
    let mut so_far = Gathered { candidates: Vec::new(), tallies: Vec::new(), held };
    let limit = Limit::of(db);
    let mut pipeline = Pipeline::of(plan, (db, tx), &limit)?;
    let mut count = 0_usize;
    loop {
        let Held::Kept(round) = pipeline else { return Ok(None) };
        count = count.saturating_add(1);
        if !one_round(round, plan, (db, tx), (degree, &limit), &mut so_far)? {
            return Ok(None);
        }
        match rounds.widened(&query, &so_far.tallies)? {
            Some(Widened::Stop { lists, wanted, kept }) => {
                crate::noted::add(crate::noted::noting().as_deref(), Noted::Rounds, count);
                if !so_far.cut(wanted, lists) {
                    return Ok(None);
                }
                so_far.settle(kept);
                break;
            }
            Some(Widened::More { cuts, wanted }) => {
                if !so_far.cut(wanted, usize::MAX) {
                    return Ok(None);
                }
                pipeline = Pipeline::of_cut(plan, (db, tx), &limit, &[Cuts::Keys(cuts)])?;
            }
            None => return Ok(None),
        }
    }
    let found = so_far.candidates.into_iter().map(|(distance, row, _, _)| (distance, row)).collect();
    let Some(rows) = gathered(read, (db, tx), (rounds, found))? else { return Ok(None) };
    Ok(Some(Box::new(checked(rows.into_iter().map(Ok), db.tx.stop_of(tx)))))
}

/// Reads the round `round` of `plan`, adding its candidates and its
/// lists' tallies to `gathered`. It returns false if a morsel declined, a
/// list's tally is missing, or the candidates' memory is refused.
///
/// # Errors
///
/// The first error of its morsels but a part's declining.
fn one_round(
    round: Pipeline,
    plan: &Plan,
    (db, tx): (&Db, TxId),
    (degree, limit): (usize, &Limit),
    gathered: &mut Gathered,
) -> Result<bool> {
    let Some(split) = round.branches.first().map(|branch| Arc::clone(&branch.split)) else { return Ok(false) };
    for given in flowed(round, plan, (db, tx), (degree, limit)) {
        let row = match given {
            Ok(row) => row,
            Err(e) => return if is_declined(&e) { Ok(false) } else { Err(e) },
        };
        gathered.candidates.push(candidate_of(&row)?);
    }
    // Every morsel but the last, of no list, tells its list's tally.
    let lists = split.morsels().saturating_sub(1);
    let before = gathered.tallies.len();
    gathered.tallies.extend((0..lists).map_while(|n| split.tally(n)));
    let held = gathered.candidates.len().saturating_mul(CANDIDATE_BYTES);
    Ok(gathered.tallies.len() == before.saturating_add(lists) && gathered.held.resize(held).is_ok())
}

// Unit tests of the candidates held between rounds (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
