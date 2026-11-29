//! \[DESIGN\] (RULES.md D1326) The last wave's partitions merged on
//! several threads each where one would hold a thread alone. A pair's
//! first grouping is split among the partitions by the second's columns
//! (RULES.md D1113), so a value of them that many groups of the first
//! share puts them all in one partition, and that partition's merge and
//! second grouping ran on one thread while the others had none left.
//!
//! The groups the wave hands each partition and those it holds are
//! counted first, no estimate. A partition that holds more than a
//! thread's share of all of them, `degree` threads sharing them, is
//! split into the fewest sub-parts, a power of two, of which each would
//! hold no more than a share if spread evenly. A sub-part is named by bits of its groups' whole keys' hashes
//! (`table/made/split.rs`), which the partition was not found by, so
//! every group of the first falls in one sub-part, and each sub-part is
//! a unit of work: its groups merged into a table of its own, then
//! grouped again by the second. The second's tables of a partition's
//! sub-parts are merged, a group's states added and its number the
//! least, and finished as the partition's table would have been. This is
//! the split of a skewed partition into smaller ones that the threads
//! share, as DeWitt, Naughton, Schneider and Seshadri, "Practical Skew
//! Handling in Parallel Joins" (VLDB 1992, section 3), assign a heavy
//! key's tuples to several virtual processors.
//!
//! Only a pair whose second grouping reads the first's groups as a batch
//! in a table, crosses no partition and whose set functions merged in
//! any order give the same states is split (`Outer::splits`). Each group
//! of the second takes a group of the first in one sub-part alone, so
//! its count of them, its exact totals and extremes are those of the
//! partition whatever the order the sub-parts' tables are merged in.
//! Should a sub-part's groups not lie in the order of their first rows,
//! which the second's table needs, the partition is merged whole again
//! as before.

use std::sync::{Arc, PoisonError};

use super::super::super::run::{Lead, Morsels};
use super::super::Grouping;
use super::super::regrouped::Outer;
use super::super::runs::Run;
use super::Frozen;
use super::PARTS;
use super::shared::{Shared, Sharing, merged_part};
use super::wide::{Kept, Widen, kept_of, thawed_and_merged};
use crate::error::Result;
use crate::exec::table::{GroupTable, Made};
use crate::exec::{Db, Runner, broken};
use crate::txn::TxId;

/// A unit of the last wave's merge: partition `part`, whole if `bits` is
/// 0, else its sub-part `sub` of those `bits` bits name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Unit {
    pub(super) part: usize,
    pub(super) sub: usize,
    pub(super) bits: u32,
}

/// What a unit gives: a partition's groups finished, or a sub-part's
/// second table frozen, or none of a sub-part whose groups are not in
/// the order of their first rows.
enum Piece {
    Run(Run),
    Second(Made),
    Unordered,
}

/// The units of the partitions whose groups are `held`, a partition's
/// each, of which those that may be split (`true`) are split where they
/// hold more than a share of all of them on `degree` threads, into the
/// fewest sub-parts, a power of two, of which each would hold no more
/// than a share; every other partition one unit. A partition holds no
/// more than every share, so its sub-parts are no more than the power
/// of two next to `degree`.
pub(super) fn units(held: &[(usize, bool)], degree: usize) -> Vec<Unit> {
    let all = held.iter().fold(0_usize, |sum, &(groups, _)| sum.saturating_add(groups));
    let mut units = Vec::with_capacity(held.len());
    for (part, &(groups, splits)) in held.iter().enumerate() {
        let shares = groups.saturating_mul(degree).div_ceil(all.max(1));
        let subs = if splits && shares > 1 { shares.next_power_of_two() } else { 1 };
        let bits = subs.trailing_zeros();
        units.extend((0..subs).map(|sub| Unit { part, sub, bits }));
    }
    units
}

/// \[DESIGN\] (RULES.md D1326) Merges the morsels of the last `wave` into
/// each partition's groups on up to `degree` threads, a partition past
/// `widen` groups wide and gathered into a table at the end (`wide.rs`),
/// a partition that would hold a thread alone a sub-part a unit: each
/// partition's groups finished, with their numbers, in the order of
/// their first rows. The run leads its reader by `wide` units a thread
/// (RULES.md D1282).
///
/// # Errors
///
/// As merging or finishing a partition fails.
pub(super) fn finished_wave(
    (grouping, frozen): (&Arc<Grouping>, &Frozen),
    wave: Vec<Arc<Made>>,
    (db, tx, degree): (&Db, TxId, usize),
    (wide, widen, sharing): (usize, Widen, Sharing),
) -> Result<Vec<Run>> {
    let splits = |outer: &Outer| outer.splits(&grouping.spec.aggs, grouping.spec.groups.len());
    if !grouping.outer.as_ref().is_some_and(splits) {
        return whole_wave((grouping, frozen), wave, (db, tx, degree), (wide, widen, sharing));
    }
    let units = Arc::new(units(&held_of(frozen, &wave), degree));
    let taken = Arc::new(taken_of(frozen, &units));
    let (grouping_for, kept, wave, db_for) = (Arc::clone(grouping), Arc::clone(frozen), Arc::new(wave), db.clone());
    let (units_for, taken_for, wave_for) = (Arc::clone(&units), Arc::clone(&taken), Arc::clone(&wave));
    let finish = Box::new(move |u: usize| {
        let runner = Runner::new(&db_for, tx);
        let unit = units_for.get(u).copied().ok_or_else(|| broken("a unit of the last wave past the last"))?;
        if unit.bits > 0 {
            let held = taken_for.get(unit.part).and_then(Option::as_ref);
            return sub_merged(&grouping_for, (held, &wave_for), unit, &runner);
        }
        let merged = thawed_and_merged(&grouping_for, (&kept, unit.part), (&wave_for, false), &widen)?;
        kept_of(&grouping_for, merged, &runner).map(Piece::Run)
    });
    let pieces = Morsels::led(db, tx, (units.len(), degree), finish, Some(Lead::unmetered(wide))).collect::<Result<Vec<_>>>()?;
    gathered(grouping, (&units, pieces), (&taken, &wave), &Runner::new(db, tx))
}

/// As `finished_wave`, each partition one unit, of a grouping no
/// partition of which is split; a wave of texts in two passes, its
/// chunks shared as `sharing` says (`shared.rs`, RULES.md D1411).
///
/// # Errors
///
/// As merging or finishing a partition fails.
fn whole_wave(
    (grouping, frozen): (&Arc<Grouping>, &Frozen),
    wave: Vec<Arc<Made>>,
    (db, tx, degree): (&Db, TxId, usize),
    (wide, widen, sharing): (usize, Widen, Sharing),
) -> Result<Vec<Run>> {
    let (grouping, kept, wave, db_for) = (Arc::clone(grouping), Arc::clone(frozen), Arc::new(wave), db.clone());
    let shared = Shared::merged((&grouping, &kept), &wave, (db, tx, degree), (wide, &widen, sharing))?;
    let finish = Box::new(move |p: usize| {
        let merged = merged_part(shared.as_deref(), &grouping, (&kept, p), &wave, &widen)?;
        kept_of(&grouping, merged, &Runner::new(&db_for, tx))
    });
    Morsels::led(db, tx, (PARTS, degree), finish, Some(Lead::unmetered(wide))).collect()
}

/// The groups each partition holds frozen and is handed by `wave`, and
/// whether it may be split: if its groups are a table's.
fn held_of(frozen: &Frozen, wave: &[Arc<Made>]) -> Vec<(usize, bool)> {
    let held = |p: usize| {
        let handed = wave.iter().fold(0_usize, |sum, made| sum.saturating_add(made.groups_of(p)));
        let slot = frozen.get(p).map(|slot| slot.lock().unwrap_or_else(PoisonError::into_inner));
        match slot.as_deref() {
            Some(Some(Kept::Table(made))) => (handed.saturating_add(made.groups()), true),
            Some(Some(Kept::Wide(_))) => (handed, false),
            Some(None) | None => (handed, true),
        }
    };
    (0..PARTS).map(held).collect()
}

/// The groups each partition split among `units` holds frozen, taken
/// from `frozen` to be shared by its sub-parts; none of another.
fn taken_of(frozen: &Frozen, units: &[Unit]) -> Vec<Option<Arc<Made>>> {
    let taken = |p: usize| {
        let split = units.iter().any(|unit| unit.part == p && unit.bits > 0);
        let held = frozen.get(p).filter(|_| split).and_then(|slot| slot.lock().unwrap_or_else(PoisonError::into_inner).take());
        match held {
            Some(Kept::Table(made)) => Some(Arc::new(made)),
            Some(Kept::Wide(_)) | None => None,
        }
    };
    (0..PARTS).map(taken).collect()
}

/// The groups of the first of the sub-part `unit` names: those of
/// `held`, its partition's frozen, and of the partition of each Made of
/// `wave`, merged into a table of its own, then grouped again by the
/// second, that table frozen; none if they are not in the order of
/// their first rows.
///
/// # Errors
///
/// As merging the groups, or a set function of the second, fails.
fn sub_merged(grouping: &Grouping, (held, wave): (Option<&Arc<Made>>, &[Arc<Made>]), unit: Unit, runner: &Runner) -> Result<Piece> {
    let read = grouping.read.as_ref().ok_or_else(|| broken("a grouping by batch reads no batch"))?;
    let (sub, mut table) = ((unit.sub, unit.bits), GroupTable::new(read.groups.len(), &grouping.spec.aggs, &grouping.seed, usize::MAX));
    // Room for its share of the wave's groups is made once, as a whole
    // partition's is (`thawed_and_merged`).
    if let Some(first) = wave.first() {
        let handed = wave.iter().fold(0_usize, |sum, made| sum.saturating_add(made.groups_of(unit.part)));
        table.reserve(first, handed.checked_shr(unit.bits).unwrap_or(0));
    }
    if let Some(made) = held {
        table.absorb_sub(made, None, sub)?;
    }
    for made in wave.iter().filter(|made| made.groups_of(unit.part) > 0) {
        table.absorb_sub(made, Some(unit.part), sub)?;
    }
    let Some(outer) = grouping.outer.as_ref().filter(|outer| outer.tabled(&table)) else { return Ok(Piece::Unordered) };
    let second = outer.sub_table(table, (runner, &grouping.seed))?;
    second.ok_or_else(|| broken("a second grouping made in a table reads no batch"))?.frozen().map(Piece::Second)
}

/// Each partition's groups finished, of the `pieces` its `units` gave
/// in their order (`partition_run`).
///
/// # Errors
///
/// As merging or finishing a partition fails.
fn gathered(
    grouping: &Grouping,
    (units, pieces): (&[Unit], Vec<Piece>),
    (taken, wave): (&[Option<Arc<Made>>], &[Arc<Made>]),
    runner: &Runner,
) -> Result<Vec<Run>> {
    let (mut runs, mut pieces, mut at) = (Vec::new(), pieces.into_iter(), 0_usize);
    while let Some(&unit) = units.get(at) {
        let subs = 1_usize.checked_shl(unit.bits).unwrap_or(1);
        at = at.saturating_add(subs);
        let of: Vec<Piece> = pieces.by_ref().take(subs).collect();
        runs.push(partition_run(grouping, (unit, of), (taken, wave), runner)?);
    }
    Ok(runs)
}

/// The groups of the partition of `unit`, finished, of the `pieces` of
/// its units: a whole partition's as it gave them, a split one's second
/// tables merged and finished, or, if a sub-part's groups were not in
/// order, the partition merged whole again of `taken` and `wave`.
///
/// # Errors
///
/// As merging or finishing the partition fails.
fn partition_run(
    grouping: &Grouping,
    (unit, pieces): (Unit, Vec<Piece>),
    (taken, wave): (&[Option<Arc<Made>>], &[Arc<Made>]),
    runner: &Runner,
) -> Result<Run> {
    let mut seconds = Vec::with_capacity(pieces.len());
    for piece in pieces {
        match piece {
            Piece::Run(run) => return Ok(run),
            Piece::Second(made) => seconds.push(made),
            Piece::Unordered => return merged_whole(grouping, unit.part, (taken, wave), runner),
        }
    }
    let outer = grouping.outer.as_ref().ok_or_else(|| broken("a split partition of no pair"))?;
    second_run(grouping, outer.merged_seconds(seconds, &grouping.seed)?, runner)
}

/// Partition `part`'s groups, of `taken`, its frozen, and of `wave`,
/// merged into one table and finished, as an unsplit partition's are.
///
/// # Errors
///
/// As merging or finishing the partition fails.
fn merged_whole(grouping: &Grouping, part: usize, (taken, wave): (&[Option<Arc<Made>>], &[Arc<Made>]), runner: &Runner) -> Result<Run> {
    let read = grouping.read.as_ref().ok_or_else(|| broken("a grouping by batch reads no batch"))?;
    let mut table = GroupTable::new(read.groups.len(), &grouping.spec.aggs, &grouping.seed, usize::MAX);
    if let Some(made) = taken.get(part).and_then(Option::as_ref) {
        table.absorb_whole(made)?;
    }
    for made in wave.iter().filter(|made| made.groups_of(part) > 0) {
        table.absorb(made, part)?;
    }
    grouping.kept_of(table, runner)
}

/// The groups of `table`, a partition's second table merged of its
/// sub-parts', finished as `Grouping::kept_of` finishes the second's
/// table of a partition: its first rows of a sort, else those its HAVING
/// condition keeps, in the order of their numbers.
///
/// # Errors
///
/// As a set function's `finish`, the condition or the sort fails.
fn second_run(grouping: &Grouping, table: GroupTable, runner: &Runner) -> Result<Run> {
    if let Some(top) = &grouping.top {
        return Ok(Run::Rows(top.of_table(table)?.into_iter().map(|row| (0, row)).collect()));
    }
    let mut rows = grouping.kept(table.finished()?, runner)?;
    rows.sort_unstable_by_key(|row| row.0);
    Ok(Run::Rows(rows))
}

// Unit tests: the units of the last wave (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
