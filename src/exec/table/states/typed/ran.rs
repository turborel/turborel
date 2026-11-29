//! \[DESIGN\] (RULES.md D1438) A column of states fed runs of rows of one group
//! each, a run a group and its rows from one place of a batch to another, as a
//! grouping that looked each run up once gives them. Each run's count, or its
//! sum and count, made over its rows in a register and taken into its group
//! once, with no list of a group a row made first. It takes runs of COUNT, and
//! of SUM and AVG of integers of one scale, as the column takes them row by row
//! (`Typed::feed`). This is the run-length aggregation of Abadi, Madden and
//! Ferreira (SIGMOD 2006): an operator given a run of equal values does its
//! work once for the run.

use super::super::super::narrow;
use super::{Exact, Typed, add_count, null_at};
use crate::error::Result;
use crate::exec::Runner;
use crate::exec::batch::{Taken, eliminated};
use crate::functions::ColumnarKind;
use crate::storage::mask::index;
use crate::storage::{Batch, Column, Ints};

/// \[DESIGN\] (RULES.md D1438) A run of rows of one group, by its group and
/// the places in a batch of its first row and of the row after its last.
pub(in crate::exec) type Ran = (u32, u32, u32);

impl Typed {
    /// \[DESIGN\] (RULES.md D1438) Whether it takes runs of `batch`'s rows
    /// as `take` says. It takes them of a count of rows, or of a vector of
    /// integers, and of a sum or a mean of a vector of integers of its scale.
    pub(in crate::exec::table) fn takes_runs(&self, (batch, take): (&Batch, &Taken)) -> bool {
        let ints = |c: &usize| if let Some(Column::Ints(ints)) = batch.columns.get(*c) { Some(ints) } else { None };
        match (self, take) {
            (Typed::Count(_), Taken::Count) => true,
            (Typed::Count(_), Taken::Column(c)) => ints(c).is_some(),
            (Typed::Exact(exact), Taken::Column(c)) => ints(c).is_some_and(|ints| exact.sums_of(ints)),
            (Typed::Count(_) | Typed::Exact(_) | Typed::Approx(_) | Typed::Best(_), _) => false,
        }
    }

    /// \[DESIGN\] (RULES.md D1438) Feeds each of `runs` of `batch`'s rows
    /// to its group, as `take` says, a null eliminated heard by `runner`.
    /// It feeds them of one it takes so (`takes_runs`), else nothing.
    ///
    /// # Errors
    ///
    /// A sum past 128 bits.
    pub(in crate::exec::table) fn feed_runs(&mut self, runs: &[Ran], (batch, take): (&Batch, &Taken), runner: &Runner) -> Result<()> {
        let ints = if let Taken::Column(c) = take { batch.columns.get(*c) } else { None };
        match (self, take, ints) {
            (Typed::Count(counts), Taken::Count, _) => {
                for &(g, from, to) in runs {
                    add_count(counts, index(g), i64::from(to.saturating_sub(from)));
                }
            }
            (Typed::Count(counts), Taken::Column(_), Some(Column::Ints(ints))) => {
                let mut any = false;
                for &(g, from, to) in runs {
                    let (_, held, nulled) = summed(ints, (from, to));
                    any = any || nulled;
                    add_count(counts, index(g), held);
                }
                eliminated(any, runner);
            }
            (Typed::Exact(exact), Taken::Column(_), Some(Column::Ints(ints))) => exact.feed_runs(runs, ints, runner)?,
            (Typed::Count(_) | Typed::Exact(_) | Typed::Approx(_) | Typed::Best(_), _, _) => {}
        }
        Ok(())
    }
}

impl Exact {
    /// Whether it is a sum or a mean that takes `ints`, of its scale or
    /// of the first it is given.
    fn sums_of(&self, ints: &Ints) -> bool {
        matches!(self.kind, ColumnarKind::Sum | ColumnarKind::Avg) && self.scale.is_none_or(|scale| scale == ints.scale)
    }

    /// Takes each of `runs` of `ints` into its group, its rows' sum and
    /// how many are not null, a null eliminated heard by `runner`.
    ///
    /// # Errors
    ///
    /// A sum past 128 bits.
    fn feed_runs(&mut self, runs: &[Ran], ints: &Ints, runner: &Runner) -> Result<()> {
        self.scale.get_or_insert(ints.scale);
        let mut any = false;
        for &(g, from, to) in runs {
            let (sum, held, nulled) = summed(ints, (from, to));
            any = any || nulled;
            if held > 0 {
                self.take(index(g), sum, held)?;
            }
        }
        eliminated(any, runner);
        Ok(())
    }
}

/// The sum of the integers of `ints` at the places `from` to `to`, how
/// many are not null, and whether one is null. A run is a batch's at
/// most, so 128 bits hold its sum.
fn summed(ints: &Ints, (from, to): (u32, u32)) -> (i128, i64, bool) {
    let units = ints.units.get(index(from)..index(to)).unwrap_or_default();
    let Some(nulls) = ints.nulls.as_ref() else {
        let sum = units.iter().fold(0_i128, |sum, &u| sum.saturating_add(i128::from(u)));
        return (sum, i64::try_from(units.len()).unwrap_or(i64::MAX), false);
    };
    let (mut sum, mut held) = (0_i128, 0_i64);
    for (at, &u) in (index(from)..).zip(units) {
        if !null_at(Some(nulls), at) {
            (sum, held) = (sum.saturating_add(i128::from(u)), held.saturating_add(1));
        }
    }
    (sum, held, usize::try_from(held).is_ok_and(|held| held < units.len()))
}

/// The places of a batch from `from` to `to` as a run of group `g`.
pub(in crate::exec) fn ran(g: u32, (from, to): (usize, usize)) -> Ran {
    (g, narrow(from), narrow(to))
}
