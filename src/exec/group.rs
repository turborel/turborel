//! [X3.135-1986 §5.22, §5.8] Grouping and set functions. Rows are
//! partitioned into groups, and each set function is fed its group's rows.
//!
//! \[DESIGN\] A grouping past its work area writes out rows, never an
//! accumulator, so every set function spills alike, one that writes no
//! state too (RULES.md D38). A state written (`Accumulator::write_state`),
//! a plug-in's too, is merged only by groupings made apart
//! (`physical/parallel.rs`, `functions/partial.rs`, RULES.md D53, D341).
//! A pass holds groups until they fill the work area. The
//! rows of groups it has no room for are partitioned by grouping key and
//! numbered by where they came (`partition.rs`), so each partition's groups
//! are made alone. A partition that outgrows the work area too is
//! partitioned again, as many times as SPILL.PARTITION_DEPTH says, and then
//! made in passes, each reading again the rows the last had no room for.
//! Each group is numbered by its first row, and the groups are merged by
//! number, so they are given in the order their first rows came, as in
//! memory.
//!
//! The values a DISTINCT set function has taken, of every group of a pass,
//! are kept as keys of one bag, which spills to a table once they outgrow
//! it (`exec/work.rs`). The work area is split in two, half the groups' and
//! half the bag's, so they hold no more than one. The values of the inverse
//! distribution functions of a pass are sorted in a part of their own of
//! what is left, split so again (`group/distribution.rs`).

mod distribution;
mod streamed;

pub(super) use streamed::{Adjacent, streamed_distinct, streamed_grouping};

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use self::distribution::{Pick, Sorted, Sorting, picked_of, picks, seeded};
use super::partition::{Partitioner, merge_all, numbered, unnumbered};
use super::work::{Bag, Work};
use super::{RowIter, Runner, column, eval, eval_cond, failed, warn};
use crate::error::{Result, SqlState};
use crate::exec::Db;
use crate::functions::Accumulator;
use crate::logical::{AggCall, Cond, Truth};
use crate::spill::{Records, SpillRun, norm_row, put_norm, row_bytes};
use crate::storage::Row;
use crate::txn::TxId;
use crate::value::Value;
use crate::value::collation::CollationRef;

/// The bytes a set function's state takes in memory, near enough.
pub(super) const STATE_BYTES: usize = 64;

/// What a grouping groups by and computes.
pub(super) struct Spec {
    /// The grouping columns.
    pub(super) groups: Vec<usize>,
    /// What each groups by, if one is not the default collation.
    pub(super) collations: Vec<Option<CollationRef>>,
    /// The set functions.
    pub(super) aggs: Vec<AggCall>,
    /// [ISO/IEC 9075-2:2023 §7.13 GR2a] The values of groups made before
    /// any row, so they are groups even of no rows.
    pub(super) seeds: Vec<Row>,
}

/// [ISO/IEC 9075-2:2023 §4.3.2] (RULES.md D1183) Which grouping columns a
/// grouping under `collations` that reads vectors groups unpadded, if it
/// may read them. Each column is by no collation, or by one of NO PAD that
/// orders strings as their octets do, whose strings a table hashes and
/// compares in place. None if a column is by any other collation, whose
/// sort keys rows alone are grouped by.
pub(in crate::exec) fn unpadded_keys(collations: &[Option<CollationRef>]) -> Option<Vec<bool>> {
    collations.iter().map(|c| c.as_ref().map_or(Some(false), |c| c.is_octets().then_some(true))).collect()
}

/// The key of a group of `values`, by their sort keys where `spec` says, so
/// values equal by a collation are of one group, which keeps the first's
/// [ISO/IEC 9075:1992 §8.2 GR3c].
pub(in crate::exec) fn group_key(spec: &Spec, values: &Row) -> Result<Vec<u8>> {
    if spec.collations.is_empty() {
        return Ok(norm_row(values));
    }
    let keyed = |(v, c): (&Value, &Option<CollationRef>)| c.as_ref().map_or_else(|| Ok(v.clone()), |c| c.sort_key(v));
    Ok(norm_row(&values.iter().zip(&spec.collations).map(keyed).collect::<Result<Row>>()?))
}

/// One group, with its grouping values, the set functions fed so far, of its
/// inverse distribution functions what picks their values, and the number
/// of its first row, which orders the output.
struct Group {
    first: u64,
    values: Row,
    /// Its key (`group_key`), as the pass found it by, which a DISTINCT
    /// set function's values are told apart under.
    key: Vec<u8>,
    states: Vec<Box<dyn Accumulator>>,
    picks: Vec<Option<Pick>>,
}

/// What a pass groups, seeds, each its group's values, and then rows, each
/// with its number.
enum Seeded {
    Seed(u64, Row),
    Row(u64, Row),
}

/// What a pass groups, in order.
type Numbered<'a> = Box<dyn Iterator<Item = Result<Seeded>> + 'a>;

/// Groups finished, each with the number of its first row, in that order.
pub(super) type Finished = Vec<(u64, Row)>;

/// [X3.135-1986 §5.22 GR2] The groups of `input` under `spec`, the rows
/// whose grouping values are identical, nulls included per
/// [X3.135-1986 §5.11 GR7], each the grouping values, then one result per
/// set function, in the order their first rows came, in a work area of
/// `db`, read as `tx` sees it. They are made at once, as grouping must see
/// every row. The one group of a grouping by no column, of set functions
/// none DISTINCT or of an inverse distribution, is made as it is asked for,
/// with no key or work area (`streamed::whole`, RULES.md D785). Never
/// inlined into the caller, whose frame is on the stack while its input is
/// made (RULES.md R-CF-6).
#[inline(never)]
pub(super) fn grouping(spec: Spec, input: RowIter, db: &Db, tx: TxId) -> RowIter {
    match streamed::whole(spec, input, db, tx) {
        streamed::Whole::Made(rows) => rows,
        streamed::Whole::Keyed(spec, input) => Grouper::new(spec, db, tx).grouped(input).unwrap_or_else(failed),
    }
}

/// A grouping being made, in its work area, and, of DISTINCT set
/// functions, the half of it their bag of values taken holds, and of
/// inverse distribution functions, the part their values are sorted in.
struct Grouper {
    spec: Spec,
    runner: Runner,
    work: Work,
    bag: Option<Work>,
    sorts: Option<Work>,
}

/// What the rows of a pass are fed to beside their groups, the bag of the
/// values DISTINCT set functions took, and the sort of the values of
/// inverse distribution functions.
struct Fed<'a> {
    runner: &'a Runner,
    seen: Bag,
    sorting: Option<Sorting>,
    /// The key of a value a DISTINCT set function took, made again for
    /// each in the same bytes, so none is allocated for a value seen.
    key: Vec<u8>,
}

/// Where a pass writes the rows of the groups it has no room for, to
/// partitions or to one run for the next pass, each made when first
/// needed.
enum Overflow {
    Partitions(Option<Partitioner>),
    Run(Option<Box<dyn SpillRun>>),
}

impl Overflow {
    /// Writes `record`, of grouping key `key`, in `work`.
    fn push(&mut self, key: &[u8], record: &[u8], work: &mut Work) -> Result<()> {
        match self {
            Overflow::Partitions(parts) => {
                let parts = match parts {
                    Some(parts) => parts,
                    None => parts.insert(Partitioner::of(work)?),
                };
                parts.push(key, record)
            }
            Overflow::Run(run) => {
                let run = match run {
                    Some(run) => run,
                    None => run.insert(work.run()?),
                };
                run.push(record)
            }
        }
    }
}

impl Grouper {
    /// A grouping under `spec`, in a work area of `db`, read as `tx` sees
    /// it, split in two if a set function is DISTINCT, and what is left in
    /// two again if one is an inverse distribution function.
    fn new(spec: Spec, db: &Db, tx: TxId) -> Grouper {
        let mut work = Work::of(db, tx);
        let bag = spec.aggs.iter().any(|a| a.distinct).then(|| work.split());
        let sorts = spec.aggs.iter().any(|a| a.distribution.is_some()).then(|| work.split());
        Grouper { spec, runner: Runner::new(db, tx), work, bag, sorts }
    }

    /// A new group of the grouping values `values`, its first row numbered
    /// `first`, which is `row`, or none of a group of no rows.
    fn group(&self, first: u64, (values, key): (Row, Vec<u8>), row: Option<&Row>) -> Result<Group> {
        let picks = match row {
            Some(row) => picks(&self.spec.aggs, row, &self.runner)?,
            None => picks(&self.spec.aggs, &seeded(&self.spec.aggs, &self.spec.groups, &values), &self.runner)?,
        };
        Ok(Group { first, values, key, states: fresh(&self.spec), picks })
    }

    /// The groups of `input`, from memory if they fit the work area, else
    /// merged from runs. Without GROUP BY, there is a single group even of
    /// no rows ([X3.135-1986 §5.23 GR1, §5.25 GR1]), and the seeds are
    /// groups too, made first, numbered before the rows, in the first pass,
    /// which holds them whatever else it holds.
    fn grouped(&mut self, input: RowIter) -> Result<RowIter> {
        let mut overflow = Overflow::Partitions(None);
        let seeds = std::mem::take(&mut self.spec.seeds);
        let first = u64::try_from(seeds.len()).unwrap_or(u64::MAX);
        let seeded = (0_u64..).zip(seeds).map(|(n, values)| Ok(Seeded::Seed(n, values)));
        let rows = (first..).zip(input).map(|(n, r)| r.map(|row| Seeded::Row(n, row)));
        let mut held = self.pass(Box::new(seeded.chain(rows)), &mut overflow)?;
        if self.spec.groups.is_empty() && held.is_empty() {
            held.push((0, finished(self.group(0, (Vec::new(), Vec::new()), None)?, &self.spec.aggs, None)?));
        }
        let Overflow::Partitions(Some(parts)) = overflow else { return Ok(Box::new(held.into_iter().map(|(_, row)| Ok(row)))) };
        let mut sources = vec![self.written(held)?];
        for run in parts.into_runs() {
            self.partition(run.into_records()?, (0, &mut sources))?;
        }
        Ok(Box::new(merge_all(sources, &mut self.work)?.map(|r| r.map(|(_, row)| row))))
    }

    /// The groups of the numbered rows `partition`, partitioned `depth`
    /// times again before, each pass's groups a run added to `sources`.
    fn partition(&mut self, partition: Records, (depth, sources): (usize, &mut Vec<Records>)) -> Result<()> {
        let mut next = Some(partition);
        while let Some(records) = next.take() {
            let mut overflow = if depth < self.work.depth() { Overflow::Partitions(None) } else { Overflow::Run(None) };
            let types = self.work.types().clone();
            let lobs = self.work.lobs().clone();
            let records = records.map(move |r| r.and_then(|record| unnumbered(&record, &types, &lobs)).map(|(n, row)| Seeded::Row(n, row)));
            let held = self.pass(Box::new(records), &mut overflow)?;
            sources.push(self.written(held)?);
            match overflow {
                Overflow::Partitions(Some(parts)) => {
                    for run in parts.into_runs() {
                        self.partition(run.into_records()?, (depth.saturating_add(1), &mut *sources))?;
                    }
                }
                Overflow::Run(Some(run)) => next = Some(run.into_records()?),
                Overflow::Partitions(None) | Overflow::Run(None) => {}
            }
        }
        Ok(())
    }

    /// Groups the numbered rows `rows`, as many groups as the work area
    /// holds, the rows of the others written to `overflow`.
    fn pass(&mut self, rows: Numbered<'_>, overflow: &mut Overflow) -> Result<Finished> {
        let (mut found, mut bytes) = (HashMap::<Vec<u8>, Group>::new(), 0_usize);
        let seen = Bag::new(self.bag.as_ref().unwrap_or(&self.work).another());
        let sorting = self.sorts.as_ref().map(|w| Sorting::new(w.another()));
        let mut fed = Fed { runner: &self.runner, seen, sorting, key: Vec::new() };
        for r in rows {
            let (n, row) = match r? {
                Seeded::Seed(n, values) => {
                    let key = group_key(&self.spec, &values)?;
                    bytes = bytes.saturating_add(group_bytes(&key, &values));
                    if let Entry::Vacant(vacant) = found.entry(key) {
                        let kept = vacant.key().clone();
                        vacant.insert(self.group(n, (values, kept), None)?);
                    }
                    continue;
                }
                Seeded::Row(n, row) => (n, row),
            };
            let values: Row = self.spec.groups.iter().map(|&c| column(&row, c).cloned()).collect::<Result<_>>()?;
            // One look-up of the key of a row finds its group, or makes it.
            let group = match found.entry(group_key(&self.spec, &values)?) {
                Entry::Occupied(occupied) => occupied.into_mut(),
                Entry::Vacant(vacant) => {
                    if bytes > self.work.limit() {
                        overflow.push(vacant.key(), &numbered(n, &row, self.work.lobs()), &mut self.work)?;
                        continue;
                    }
                    bytes = bytes.saturating_add(group_bytes(vacant.key(), &values));
                    bytes = bytes.saturating_add(self.spec.aggs.len().saturating_mul(STATE_BYTES));
                    let kept = vacant.key().clone();
                    vacant.insert(self.group(n, (values, kept), Some(&row))?)
                }
            };
            feed(&self.spec.aggs, group, &row, &mut fed)?;
        }
        let mut found: Vec<Group> = found.into_values().collect();
        found.sort_by_key(|g| g.first);
        let mut sorted = fed.sorting.map(Sorting::sorted).transpose()?;
        found.into_iter().map(|g| (g.first, finished(g, &self.spec.aggs, sorted.as_mut()))).map(|(n, row)| row.map(|r| (n, r))).collect()
    }

    /// Groups `held` in a run of the work area, read from the first.
    fn written(&mut self, held: Finished) -> Result<Records> {
        let mut run = self.work.run()?;
        for (n, row) in held {
            run.push(&numbered(n, &row, self.work.lobs()))?;
        }
        run.into_records()
    }
}

/// The bytes a group of key `key` and values `values` holds of the work
/// area beside its set functions. Its key is held twice, as the key it is
/// found by and in the group, for its DISTINCT set functions.
fn group_bytes(key: &[u8], values: &Row) -> usize {
    key.len().saturating_mul(2).saturating_add(row_bytes(values))
}

/// The set functions of a new group, fed nothing.
fn fresh(spec: &Spec) -> Vec<Box<dyn Accumulator>> {
    spec.aggs.iter().map(|a| a.func.0.accumulator(a.result.clone())).collect()
}

/// Feeds each set function of `group`, of grouping key `key`, its
/// argument of `row`, the values each DISTINCT one took kept in the bag of
/// `fed`, those of each inverse distribution function sorted in its sort.
fn feed(aggs: &[AggCall], group: &mut Group, row: &Row, fed: &mut Fed<'_>) -> Result<()> {
    let (runner, seen, sorting, scratch) = (fed.runner, &mut fed.seen, &mut fed.sorting, &mut fed.key);
    let Group { first, key, states, picks, .. } = group;
    for (n, (a, acc)) in aggs.iter().zip(states.iter_mut()).enumerate() {
        // [ISO/IEC 9075-2:2023 §10.9 GR4] a row its filter is not true of
        // is not aggregated, its argument not computed.
        if !admitted(a.filter.as_ref(), row, runner)? {
            continue;
        }
        match &a.arg {
            // [X3.135-1986 §5.8 GR4b] COUNT(*) counts rows.
            None => acc.update(&Value::Null)?,
            Some(e) => {
                let v = eval(e, row, runner)?;
                // [ISO/IEC 9075:1992 §6.5 GR1b] a null eliminated warns.
                if v.is_null() {
                    warn(runner, SqlState::NULL_VALUE_ELIMINATED);
                }
                // [ISO/IEC 9075-2:2023 §10.9 GR10f] an inverse distribution
                // function's values not null are sorted.
                if let (Some(d), Some(pick), Some(sorting)) = (&a.distribution, picks.get_mut(n).and_then(Option::as_mut), sorting.as_mut())
                {
                    sorting.push((*first, n), (d.order, pick), v)?;
                    continue;
                }
                // The group's key, the function's place, and the value make one
                // key for each value each function of each group took.
                let taken = || {
                    scratch.clear();
                    scratch.extend_from_slice(key);
                    scratch.extend_from_slice(&u32::try_from(n).unwrap_or(u32::MAX).to_le_bytes());
                    put_norm(&v, scratch);
                    seen.add_new(scratch)
                };
                if joins_argument(a.distinct, &v, taken)? {
                    acc.update(&v)?;
                }
            }
        }
    }
    Ok(())
}

/// What a set function takes of a row. It is nothing, its filter not true
/// of it, or the row, counted by COUNT(*), or its argument's value.
pub(super) enum Argument {
    Passed,
    Counted,
    Value(Value),
}

/// What the set function `a` takes of `row`, as a streamed grouping
/// feeds it (`group/streamed.rs`), its argument computed by
/// `runner`. It is nothing of a row its filter is not true of, the argument
/// not computed [ISO/IEC 9075-2:2023 §10.9 GR4]. A null argument warns as
/// it is eliminated [ISO/IEC 9075:1992 §6.5 GR1b].
pub(super) fn argument(a: &AggCall, row: &Row, runner: &Runner) -> Result<Argument> {
    if !admitted(a.filter.as_ref(), row, runner)? {
        return Ok(Argument::Passed);
    }
    let Some(e) = &a.arg else { return Ok(Argument::Counted) };
    let v = eval(e, row, runner)?;
    if v.is_null() {
        warn(runner, SqlState::NULL_VALUE_ELIMINATED);
    }
    Ok(Argument::Value(v))
}

/// [ISO/IEC 9075-2:2023 §10.9 GR4] Whether a set function of the filter
/// `filter` aggregates `row`, which it does if the filter is true of it or
/// none is written.
pub(super) fn admitted(filter: Option<&Cond>, row: &Row, runner: &Runner) -> Result<bool> {
    match filter {
        None => Ok(true),
        Some(c) => Ok(eval_cond(c, row, runner)? == Truth::True),
    }
}

/// The row of a finished group, its grouping values and then each set
/// function's result, of `aggs`, of an inverse distribution function of
/// its values read from `sorted`.
fn finished(Group { first, values: mut row, states, picks, .. }: Group, aggs: &[AggCall], mut sorted: Option<&mut Sorted>) -> Result<Row> {
    for (n, (acc, call)) in states.into_iter().zip(aggs).enumerate() {
        match picks.get(n).and_then(Option::as_ref) {
            Some(pick) => row.push(picked_of(sorted.as_deref_mut(), (first, n), call, pick)?),
            None => row.push(acc.into_value()?),
        }
    }
    Ok(row)
}

/// [X3.135-1986 §5.8 GR1, GR2] Whether `v` joins the argument of a set
/// function. A null never does, and for DISTINCT each value joins only
/// once (`first` tells whether this is its first time, and keeps it).
fn joins_argument(distinct: bool, v: &Value, first: impl FnOnce() -> Result<bool>) -> Result<bool> {
    if v.is_null() {
        return Ok(false);
    }
    if !distinct {
        return Ok(true);
    }
    first()
}

// Unit tests of the set-function argument decision, and of groups made before
// any row (RULES.md R-TEST-1, R-TEST-8).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::MemoryCatalog;
    use crate::db::State;
    use crate::txn::NO_TRANSACTION;
    use crate::value::Decimal;
    use std::sync::Arc;

    /// Verifies: [ISO/IEC 9075-2:2023 §7.13 GR2a] (Feature T431) a seed is a
    /// group even of no rows, its set functions fed nothing. Rows of its
    /// values feed it, and no second group is made of them. Rows of others
    /// make groups after it.
    ///
    /// Decision: a seed's key is or is not that of a row. Each row set
    /// changes the outcome alone, which are none, one of the seed's key,
    /// and one of another key.
    #[test]
    fn seeds_are_groups_even_of_no_rows() {
        let db = Arc::new(State::with_builtins(Box::new(MemoryCatalog::default())));
        let count = db.functions.aggregate("COUNT").unwrap();
        let result = count.0.result_type(None).unwrap();
        let agg = AggCall { func: count, arg: None, distinct: false, result, filter: None, distribution: None, label: "COUNT(*)".into() };
        let int = |n: i128| Value::Exact(Decimal::new(n, 0));
        let grouped = |input: Vec<Row>| {
            let spec = Spec { groups: vec![0], collations: Vec::new(), aggs: vec![agg.clone()], seeds: vec![vec![int(9)]] };
            let rows = grouping(spec, Box::new(input.into_iter().map(Ok)), &Db::of(&db), NO_TRANSACTION);
            rows.map(|r| r.unwrap().iter().map(|v| format!("{v:?}")).collect::<Vec<_>>().join(",")).collect::<Vec<_>>()
        };
        let (nine, five) = (format!("{:?}", int(9)), format!("{:?}", int(5)));
        assert_eq!(grouped(Vec::new()), [format!("{nine},{:?}", int(0))]);
        assert_eq!(grouped(vec![vec![int(9)]]), [format!("{nine},{:?}", int(1))]);
        assert_eq!(grouped(vec![vec![int(5)]]), [format!("{nine},{:?}", int(0)), format!("{five},{:?}", int(1))]);
    }

    /// Verifies: [DESIGN] RULES.md D38. A group's key counts against the work
    /// area once for each copy held, the map's and the group's. Regression test
    /// (R-TEST-7).
    #[test]
    fn both_copies_of_a_key_are_counted() {
        let values: Row = vec![Value::Null];
        assert_eq!(group_bytes(&[], &values), row_bytes(&values));
        assert_eq!(group_bytes(&[1, 2, 3], &values), row_bytes(&values).saturating_add(6));
    }

    /// Verifies: [X3.135-1986 §5.23 GR1, §5.25 GR1] RULES.md D785 a
    /// grouping by no column, made before no row, of set functions none
    /// DISTINCT, is its one group, made whole. Of no rows too, its set
    /// functions are fed nothing. Any grouping column, seed or DISTINCT set
    /// function makes it by key.
    ///
    /// Decision: `!groups.is_empty() || !seeds.is_empty() || alone`. MC/DC:
    /// all false (whole), and then each true alone (by key).
    #[test]
    fn a_grouping_by_no_column_is_made_whole() {
        let db = Arc::new(State::with_builtins(Box::new(MemoryCatalog::default())));
        let count = db.functions.aggregate("COUNT").unwrap();
        let result = count.0.result_type(None).unwrap();
        let agg = |distinct: bool| AggCall {
            func: count.clone(),
            arg: distinct.then(|| crate::logical::Expr::Column(0)),
            distinct,
            result: result.clone(),
            filter: None,
            distribution: None,
            label: "COUNT".into(),
        };
        let int = |n: i128| Value::Exact(Decimal::new(n, 0));
        let spec =
            |groups: Vec<usize>, seeds: Vec<Row>, distinct| Spec { groups, collations: Vec::new(), aggs: vec![agg(distinct)], seeds };
        let rows = |n: i128| -> RowIter { Box::new((0..n).map(move |i| Ok(vec![int(i.rem_euclid(2))]))) };
        let shown = |given: RowIter| given.map(|r| format!("{:?}", r.unwrap())).collect::<Vec<_>>();
        let made = |s: Spec, n| match streamed::whole(s, rows(n), &Db::of(&db), NO_TRANSACTION) {
            streamed::Whole::Made(given) => Some(shown(given)),
            streamed::Whole::Keyed(..) => None,
        };
        let one = |n| Some(vec![format!("{:?}", vec![int(n)])]);
        assert_eq!(made(spec(Vec::new(), Vec::new(), false), 0), one(0));
        assert_eq!(made(spec(Vec::new(), Vec::new(), false), 3), one(3));
        assert_eq!(made(spec(vec![0], Vec::new(), false), 3), None);
        assert_eq!(made(spec(Vec::new(), vec![Vec::new()], false), 3), None);
        assert_eq!(made(spec(Vec::new(), Vec::new(), true), 3), None);
        let grouped = grouping(spec(Vec::new(), Vec::new(), true), rows(3), &Db::of(&db), NO_TRANSACTION);
        assert_eq!(Some(shown(grouped)), one(2));
    }

    /// Verifies: [X3.135-1986 §5.8 GR1, GR2] nulls never join a set function's
    /// argument. Without DISTINCT every other value does, with DISTINCT once.
    ///
    /// Decisions `v.is_null()` then `!distinct`. Each changes the outcome
    /// alone, null against a value (with and without DISTINCT), and
    /// DISTINCT against none, on a repeat.
    #[test]
    fn values_join_the_argument_once_per_distinct() {
        let one = Value::Exact(Decimal::new(1, 0));
        let mut seen = std::collections::HashSet::new();
        let mut joins = |distinct: bool, v: &Value| joins_argument(distinct, v, || Ok(seen.insert(v.norm()))).unwrap();
        assert!(!joins(false, &Value::Null));
        assert!(!joins(true, &Value::Null));
        assert!(joins(false, &one));
        assert!(joins(false, &one)); // a repeat still joins without DISTINCT
        assert!(joins(true, &one)); // first time with DISTINCT
        assert!(!joins(true, &one)); // a repeat does not
    }
}
