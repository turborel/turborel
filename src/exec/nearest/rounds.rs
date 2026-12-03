//! \[DESIGN\] (RULES.md D1580, D1579) An approximate nearest read whose
//! index searches the k nearest in rounds (`index/rounds.rs`). Each
//! morsel of a round is one list of the index. It gives the least
//! candidates of its list its in-filter took, as the serial search keeps
//! them, each a row of the bits of its distance as the index measures it,
//! an f32, its list's place in the search's order and its row's id, and beside them its
//! tally, which the morsel's split keeps (`Split::tally`). The rows are no
//! rows of the table. The asker gathers them over the rounds, keeps the
//! least of the lists before the serial search's stop, and gives them to
//! the read as its index's candidates (`gathered`), fetched, checked and
//! measured by the exact distance as the whole read's are.

use std::sync::Arc;

use super::approx::Searching;
use super::part::declined;
use super::{cut_query, slotted_measure};
use crate::engine::ivf::Rounded;
use crate::error::Result;
use crate::exec::{Db, broken};
use crate::index::{NearestQuery, NearestRounds, RowFilter};
use crate::physical::NearestRead;
use crate::storage::{Row, Tally, located, row_id_of};
use crate::txn::TxId;
use crate::value::Value;

/// A candidate a round's morsel gives, its distance as the index measures
/// it, its row's id, its list's place in the search's order, and its
/// distance decoded where the search measures its pool again so (D2790),
/// else its distance again.
pub(in crate::exec) type Candidate = (f32, u64, usize, f32);

/// `read`'s index searching it in rounds and its query as each part
/// searches it, if it is an approximate read of the k nearest and its
/// index searches that in rounds.
///
/// # Errors
///
/// If its measure has no constant operand; as finding its index.
pub(in crate::exec) fn rounds_of(read: &NearestRead, db: &Db) -> Result<Option<(Arc<dyn NearestRounds>, NearestQuery)>> {
    if read.approximate.is_none() || read.radius().is_some() {
        return Ok(None);
    }
    let read = slotted_measure(read.clone(), db)?;
    let Some(query) = read.query() else { return Err(broken("a nearest read has no constant distance operand")) };
    let query = cut_query(&read, query);
    let index = Arc::clone(db.index_of(&read.index)?);
    Ok(index.nearest_rounds(&query).map(|rounds| (rounds, query)))
}

/// \[DESIGN\] (RULES.md D1580) The rows of part `n` of a round of `read`,
/// searched in rounds by `rounds` for `query`, cut at `cuts`, as `tx` sees
/// them, each a candidate as the module says, and the part's tally, none
/// of a part of no list.
///
/// # Errors
///
/// As the whole read's, and `declined` of a part its index cannot search.
pub(in crate::exec) fn round_part(
    read: &NearestRead,
    (rounds, query): (&dyn NearestRounds, &NearestQuery),
    (db, tx): (&Db, TxId),
    (cuts, n): (&[Vec<u8>], usize),
) -> Result<(Vec<Row>, Option<Tally>)> {
    if let Some(stop) = db.tx.stop_of(tx) {
        stop.check()?;
    }
    let Some(plan) = read.approximate.as_ref() else { return Err(broken("an approximate read asks nothing approximate")) };
    let read = slotted_measure(read.clone(), db)?;
    let storage = Arc::clone(db.storage_of(&read.table)?);
    let index = Arc::clone(db.index_of(&read.index)?);
    let search = Searching::of(&read, &*storage, (db, tx))?;
    let mut filter = search.filter(&index, plan);
    let filter = filter.as_mut().map(|f| -> &mut dyn RowFilter { f });
    let Some(Rounded { found, settled, list }) = rounds.round_part(query, filter, (cuts, n))? else { return Err(declined()) };
    let place = list.map_or(0, |(place, _)| place);
    let place_value = located(u64::try_from(place).unwrap_or(u64::MAX));
    let settled = settled.into_iter().map(Some).chain(std::iter::repeat(None));
    let rows = found
        .into_iter()
        .zip(settled)
        .map(|((distance, row), decoded)| {
            let decoded = decoded.unwrap_or(distance);
            vec![located(u64::from(distance.to_bits())), place_value.clone(), located(row), located(u64::from(decoded.to_bits()))]
        })
        .collect();
    Ok((rows, list.map(|(_, tally)| tally)))
}

/// The candidate `row`, a round's morsel's, gives.
///
/// # Errors
///
/// SQLCODE -910 if it is not one.
pub(in crate::exec) fn candidate_of(row: &[Value]) -> Result<Candidate> {
    let [bits, place, id, decoded] = row else { return Err(broken("a round's row is not a candidate")) };
    let (Some(bits), Some(place), Some(id), Some(decoded)) = (row_id_of(bits)?, row_id_of(place)?, row_id_of(id)?, row_id_of(decoded)?)
    else {
        return Err(broken("a round's candidate lacks a field"));
    };
    let single = |word: u64| u32::try_from(word).map(f32::from_bits).map_err(|_| broken("a round's candidate's distance is no f32"));
    Ok((single(bits)?, id, usize::try_from(place).unwrap_or(usize::MAX), single(decoded)?))
}

/// \[DESIGN\] (RULES.md D1580) The rows of `read` whose index's candidates
/// are `found`, fetched, checked and measured as the whole read's are, its
/// first, in order. None if they cannot be afforded or fewer than its
/// first qualify, so the read is run alone and searched wider as it would
/// be.
///
/// # Errors
///
/// As the whole read's.
pub(in crate::exec) fn gathered(
    read: &NearestRead,
    (db, tx): (&Db, TxId),
    (rounds, found): (Arc<dyn NearestRounds>, Vec<(f32, u64)>),
) -> Result<Option<Vec<Row>>> {
    let read = slotted_measure(read.clone(), db)?;
    let storage = Arc::clone(db.storage_of(&read.table)?);
    let index = Arc::clone(db.index_of(&read.index)?);
    let Some(entries) = rounds.entries(found, &db.memory) else { return Ok(None) };
    let search = Searching::of(&read, &*storage, (db, tx))?;
    let Some(kept) = search.kept(&index, entries)? else { return Ok(None) };
    Ok((kept.qualified >= read.first).then(|| kept.best(read.first)))
}
