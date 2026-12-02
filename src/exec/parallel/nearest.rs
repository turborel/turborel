//! \[DESIGN\] (RULES.md D1579) A nearest read run in parallel. Its index
//! cuts its search into parts (`Index::nearest_cuts`), each a morsel read
//! as the whole read is (`exec/nearest/part.rs`), here or on a member of
//! the replica group, which cuts its own copy of the index at the same
//! keys (RULES.md D1508). Each morsel gives its best rows, each followed by
//! its row's id. The part's rows are every morsel's, put in order by
//! distance, greatest first of a score, and then by row, the id then taken
//! off, so they come as the read alone gives them, its ties by row as an
//! approximate read's are (vector_standard R9.5), and the sort above takes
//! the first.
//!
//! An approximate read alone searches wider while fewer rows than asked
//! qualify (R9.3). Each morsel gives as many rows as are asked, or every
//! row of its part that qualifies if fewer, so the morsels give fewer than
//! asked only if fewer qualify in all. Then, and wherever a morsel
//! declines, the read is run alone, so it is searched wider exactly as it
//! would be.
//!
//! An approximate read of the k nearest whose index searches it in rounds
//! is read round by round instead (`parallel/rounds.rs`, RULES.md D1580).
//! Each morsel of its split is then one list, whose candidates and tally
//! it gives (`exec/nearest/rounds.rs`).

use std::cmp::Ordering;
use std::sync::{Arc, Mutex, PoisonError};

use super::Held;
use crate::error::Result;
use crate::exec::nearest::{Asked, Walked, cut_query, is_declined, part, round_part, rounds_of, slotted_measure};
use crate::exec::{Db, RowIter, broken, execute};
use crate::index::{NearestQuery, NearestRounds};
use crate::physical::{NearestRead, Plan};
use crate::storage::{Cuts, Row, Rows, Split, Tally, row_id_of};
use crate::txn::TxId;
use crate::value::Value;

/// A nearest read's parts, each a morsel, and the whole walk they share,
/// of an index cut into shares of one (RULES.md D1584).
struct NearestSplit {
    read: NearestRead,
    db: Db,
    tx: TxId,
    cuts: Vec<Vec<u8>>,
    walked: Option<Walked>,
    /// Its index searching it in rounds and the query each part asks, if
    /// it searches so (RULES.md D1580).
    rounds: Option<(Arc<dyn NearestRounds>, NearestQuery)>,
    /// Each morsel's tally, once read here or told by a member.
    tallies: Mutex<Vec<Option<Tally>>>,
}

/// The split of `read`, a nearest read of `tx`, into about `most` parts.
/// None if its index cannot cut it.
///
/// # Errors
///
/// As finding its index.
pub(super) fn split(db: &Db, tx: TxId, read: &NearestRead, most: usize) -> Result<Option<Arc<dyn Split>>> {
    let index = db.index_of(&read.index)?;
    let slotted = slotted_measure(read.clone(), db)?;
    let Some(query) = slotted.query() else { return Ok(None) };
    let Some(cuts) = index.nearest_cuts(&cut_query(&slotted, query), most.max(1)) else { return Ok(None) };
    Ok(split_at(db, tx, read, cuts))
}

/// \[DESIGN\] (RULES.md D1508, D1584) As `split`, cut at `cuts`, keys its
/// index or its copy on another member gave, which mean the same
/// candidates on every member. None if they do not ascend, or if its index
/// walks the read whole and they are not shares of the walk.
pub(super) fn split_at(db: &Db, tx: TxId, read: &NearestRead, cuts: Vec<Vec<u8>>) -> Option<Arc<dyn Split>> {
    if cuts.windows(2).any(|pair| pair.first() >= pair.last()) {
        return None;
    }
    let index = db.index_of(&read.index).ok()?;
    let walked = if Walked::walks(&**index, read) { Some(Walked::of(&cuts)?) } else { None };
    // A read its index cannot be asked of is read in parts, each of which
    // declines, and so alone.
    let rounds = rounds_of(read, db).ok().flatten();
    let tallies = Mutex::new(vec![None; cuts.len().saturating_add(1)]);
    Some(Arc::new(NearestSplit { read: read.clone(), db: db.clone(), tx, cuts, walked, rounds, tallies }))
}

/// \[DESIGN\] (RULES.md D1584) As `split_at`, of cuts another member made
/// of its copy of the index. None if this copy's graph is not the one cut,
/// which it checks once for all the morsels.
pub(super) fn split_told(db: &Db, tx: TxId, read: &NearestRead, cuts: Vec<Vec<u8>>) -> Result<Option<Arc<dyn Split>>> {
    if !db.index_of(&read.index)?.nearest_holds(read.position, &cuts) {
        return Ok(None);
    }
    Ok(split_at(db, tx, read, cuts))
}

impl NearestSplit {
    /// The tallies, a panic in a reader having poisoned none.
    fn tallies(&self) -> std::sync::MutexGuard<'_, Vec<Option<Tally>>> {
        self.tallies.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The rows of morsel `n`, a part of a round of a search in rounds by
    /// `rounds` for `query`, its tally kept.
    fn rounded(&self, (rounds, query): (&dyn NearestRounds, &NearestQuery), n: usize) -> Result<Vec<Row>> {
        let (rows, tally) = round_part(&self.read, (rounds, query), (&self.db, self.tx), (&self.cuts, n))?;
        if let (Some(tally), Some(slot)) = (tally, self.tallies().get_mut(n)) {
            *slot = Some(tally);
        }
        Ok(rows)
    }
}

impl Split for NearestSplit {
    fn morsels(&self) -> usize {
        self.cuts.len().saturating_add(1)
    }

    /// Its part `n`'s rows, each with its id, which also ends the row.
    fn morsel(&self, n: usize) -> Rows {
        let read = match &self.rounds {
            Some((rounds, query)) => self.rounded((&**rounds, query), n).map(|rows| -> RowIter { Box::new(rows.into_iter().map(Ok)) }),
            None => {
                let asked = self.walked.as_ref().map_or(Asked::Cut(&self.cuts, n), |walked| Asked::Share(walked, n));
                part(self.read.clone(), &self.db, self.tx, asked)
            }
        };
        let rows = match read {
            Ok(rows) => rows,
            Err(e) => return Box::new(std::iter::once(Err(e))),
        };
        Box::new(rows.map(|row| {
            let row = row?;
            let id = row.last().map(row_id_of).transpose()?.flatten().ok_or_else(|| broken("a nearest part's row has no id"))?;
            Ok((id, row))
        }))
    }

    fn cuts(&self) -> Option<Cuts> {
        Some(Cuts::Keys(self.cuts.clone()))
    }

    fn tally(&self, n: usize) -> Option<Tally> {
        self.tallies().get(n).copied().flatten()
    }

    fn tallied(&self, n: usize, tally: Tally) {
        if let Some(slot) = self.tallies().get_mut(n) {
            *slot = Some(tally);
        }
    }
}

/// \[DESIGN\] (RULES.md D1579) The rows of the nearest read `plan`, a
/// part, its morsels taken by up to `degree` threads here and by members,
/// in the order the read alone gives them. They are put in order as the
/// first is asked for, so what the morsels note is the asking operator's,
/// as EXPLAIN ANALYZE shows it, the morsels members gave among them.
///
/// # Errors
///
/// As starting its morsels. Those of `ordered` come as its first row.
pub(super) fn run(plan: &Plan, (db, tx): (&Db, TxId), degree: usize) -> Result<Held<RowIter>> {
    if let Plan::Nearest(read) = plan
        && let Some(rounds) = rounds_of(read, db)?
    {
        return Ok(Held::Kept(super::rounds::run(plan, (db, tx), degree, rounds)));
    }
    let Held::Kept(streamed) = super::streamed(plan, (db, tx), degree)? else { return Ok(Held::GaveWay) };
    let (plan, db) = (plan.clone(), db.clone());
    let (mut morsels, mut given): (Option<RowIter>, Option<RowIter>) = (Some(streamed), None);
    Ok(Held::Kept(Box::new(std::iter::from_fn(move || {
        if let Some(read) = morsels.take() {
            given = Some(ordered(&plan, read, (&db, tx)).unwrap_or_else(|e| Box::new(std::iter::once(Err(e)))));
        }
        given.as_mut()?.next()
    }))))
}

/// \[DESIGN\] (RULES.md D1579) The rows of `rows`, the morsels' rows of the
/// nearest read `plan`, each ending in its distance and its row's id, put
/// in order by distance and then row, their ids taken off. They are those
/// of `plan` run alone if a morsel declined, or if `plan` is approximate
/// and they are fewer than it asks.
///
/// # Errors
///
/// The first of the rows' errors but a part's declining.
pub(super) fn ordered(plan: &Plan, rows: RowIter, (db, tx): (&Db, TxId)) -> Result<RowIter> {
    let Plan::Nearest(read) = plan else { return Err(broken("a nearest part is not a nearest read")) };
    let mut kept = Vec::new();
    for row in rows {
        let row = match row {
            Ok(row) => row,
            Err(e) => return if is_declined(&e) { Ok(execute(plan.clone(), db, tx)) } else { Err(e) },
        };
        kept.push((key_of(&row, read.descending), row));
    }
    if read.approximate.is_some() && kept.len() < read.first {
        return Ok(execute(plan.clone(), db, tx));
    }
    kept.sort_by(|a, b| by_key(&a.0, &b.0));
    let given: Vec<Result<Row>> = kept
        .into_iter()
        .map(|(_, mut row)| {
            row.pop();
            Ok(row)
        })
        .collect();
    Ok(Box::new(given.into_iter()))
}

/// A row's order key, its distance, negated of a score so the greatest
/// comes first, none of a null, and its row's id.
fn key_of(row: &[Value], descending: bool) -> (Option<f64>, u64) {
    let (id, distance) = match row {
        [.., distance, id] => (row_id_of(id).ok().flatten().unwrap_or_default(), distance),
        _ => return (None, 0),
    };
    let measured = if let Value::Approx(d) = distance { Some(if descending { -*d } else { *d }) } else { None };
    (measured, id)
}

/// The order of two rows' keys. A null distance comes after every other,
/// as the read gives the rows of none last.
fn by_key(&(da, ia): &(Option<f64>, u64), &(db, ib): &(Option<f64>, u64)) -> Ordering {
    let distance = match (da, db) {
        (Some(x), Some(y)) => x.total_cmp(&y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    };
    distance.then(ia.cmp(&ib))
}

#[cfg(test)]
mod tests;
