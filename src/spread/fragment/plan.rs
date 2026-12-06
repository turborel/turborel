//! \[DESIGN\] (RULES.md D1507, D1509) A part's plan in bytes, each node a
//! tag, then its fields, its inputs after them, left before right. Names
//! are as `fragment.rs` writes them, positions (columns, widths) u32,
//! counts and estimates of rows u64 or IEEE-754 bits u64, flags u8 (0
//! false, 1 true), strings as `bytes.rs` writes them.
//!
//! ```text
//! 1 scan:        table name, columns (count u32, each u32), rows u64,
//!                cost f64, order (count u32, each u32), backward u8,
//!                most (0, or 1 and u64), located u8
//! 2 index scan:  table name, index (str), method (str), probe (probe.rs),
//!                reverse u8, columns, detail (str), est f64, cost f64,
//!                covering u8, located u8, decided (0, or 1, a cond and
//!                its column u32)
//! 3 filter:      cond, detail (str), est f64, of read u8, input
//! 4 project:     exprs (count u32, each an expr), detail (str), input
//! 5 hash join:   left, right, keys, detail (str), est f64
//! 6 outer join:  kind u8 (0 LEFT, 1 RIGHT, 2 FULL), left, right, keys, cond
//!                (0, or 1 and a cond), widths u32 u32, detail (str), est
//!                f64
//! 7 semi join:   anti u8, method u8 (0 hash, 1 build left, 2 nested), left,
//!                right, keys, cond, widths u32 u32, detail (str), est f64
//! 8 append:      left, right, est f64
//! 9 values:      rows (count u32, each: count u32, each an expr), detail
//!                (str)
//! 10 counted:    input, its count made anew where it is read
//! 11 nearest:    a nearest read (nearest.rs)
//! 12 lateral:    a lateral step and its query's plan (lateral.rs), whose
//!                plan alone holds 13 sorts, 14 limits and 15 groupings
//! keys:          count u32, each left u32, right u32, nulls u8
//! ```
//!
//! An index scan's probe is written placed with its statement's values,
//! its slots then none. The conjunct a scan decides of each entry, as a
//! spatial scan does (RULES.md D85), goes with it (RULES.md D1571).

mod lateral;
mod nearest;
pub(super) mod probe;
mod xml;

use std::sync::Arc;

use super::{MAX_DEPTH, Read, missing};
use crate::bytes::{Put, Reader};
use crate::catalog::QualifiedName;
use crate::catalog::codec::{put_name, qualified};
use crate::db::State;
use crate::error::Result;
use crate::exec::Db;
use crate::logical::{Cond, Expr, OuterJoin};
use crate::physical::{Decided, JoinKey, NodeCount, Plan, SemiJoin, SemiMethod};
use crate::txn::Persistence;
use crate::value::Value;

const SCAN: u8 = 1;
const INDEX_SCAN: u8 = 2;
const FILTER: u8 = 3;
const PROJECT: u8 = 4;
const HASH_JOIN: u8 = 5;
const OUTER_JOIN: u8 = 6;
const SEMI_JOIN: u8 = 7;
const APPEND: u8 = 8;
const VALUES: u8 = 9;
const COUNTED: u8 = 10;

/// A part's bytes being written, of a statement executed in `db`.
pub(super) struct Writer<'a> {
    pub(super) db: &'a Db,
    pub(super) out: &'a mut Vec<u8>,
    /// The index and pattern of each call of Rank it wrote, whose
    /// statistics the part carries (RULES.md D1578).
    pub(super) ranked: Vec<(String, Value)>,
    /// \[DESIGN\] (RULES.md D1605) Whether it writes a lateral step's
    /// query, whose slots stay slots (`lateral.rs`).
    pub(super) rows: bool,
}

/// The tables `plan` scans, each once, as `db` holds them. None if one is
/// not there, is temporary, or is of an engine that logs nothing.
pub(super) fn tables(plan: &Plan, db: &Db) -> Option<Vec<Read>> {
    let mut names: Vec<&QualifiedName> = Vec::new();
    scanned(plan, &mut names, 0)?;
    names.dedup();
    let mut reads: Vec<Read> = Vec::new();
    for name in names {
        if reads.iter().any(|r| &r.name == name) {
            continue;
        }
        let table = db.catalog.table(name)?;
        // A temporary table, and one whose engine logs nothing, holds no
        // rows the log gives another member (RULES.md D1509).
        let logged = db.storage_of(name).is_ok_and(|s| s.capabilities().persistence == Persistence::Logged);
        if table.temporary.is_some() || !logged {
            return None;
        }
        reads.push(Read { name: name.clone(), generation: table.generation, degree: u32::try_from(table.columns.len()).ok()? });
    }
    Some(reads)
}

/// Adds the tables `plan` scans to `names`, `depth` below its part's top.
fn scanned<'p>(plan: &'p Plan, names: &mut Vec<&'p QualifiedName>, depth: usize) -> Option<()> {
    let deeper = deeper(depth)?;
    match plan {
        Plan::SeqScan { table, .. } | Plan::IndexScan { table, .. } => names.push(table),
        Plan::Nearest(read) => names.push(&read.table),
        Plan::Filter { input, .. } | Plan::Project { input, .. } => scanned(input, names, deeper)?,
        Plan::Counted(c) => scanned(&c.input, names, deeper)?,
        Plan::HashJoin { left, right, .. } | Plan::OuterJoin { left, right, .. } | Plan::Append { left, right, .. } => {
            scanned(left, names, deeper)?;
            scanned(right, names, deeper)?;
        }
        Plan::SemiJoin(s) => {
            scanned(&s.left, names, deeper)?;
            scanned(&s.right, names, deeper)?;
        }
        Plan::Values { .. } => {}
        Plan::Unnest(u) => {
            scanned(&u.input, names, deeper)?;
            lateral::inner_scanned(&u.lateral.as_ref()?.inner, names, deeper)?;
        }
        Plan::Product { .. }
        | Plan::IndexJoin { .. }
        | Plan::MergeJoin { .. }
        | Plan::RangeJoin { .. }
        | Plan::MarkJoin { .. }
        | Plan::Aggregate { .. }
        | Plan::Distinct { .. }
        | Plan::SetOp { .. }
        | Plan::System { .. }
        | Plan::MergeAppend { .. }
        | Plan::Sort { .. }
        | Plan::Limit { .. }
        | Plan::Recursive { .. }
        | Plan::WorkTable { .. }
        | Plan::Transition { .. }
        | Plan::Window { .. }
        | Plan::Recognize { .. }
        | Plan::Polymorphic { .. }
        | Plan::Parallel { .. }
        | Plan::Transfer { .. }
        | Plan::Shared { .. } => return None,
    }
    Some(())
}

/// The depth below `depth`, if it is within `MAX_DEPTH`.
pub(super) fn deeper(depth: usize) -> Option<usize> {
    (depth < MAX_DEPTH).then(|| depth.saturating_add(1))
}

impl<'a> Writer<'a> {
    /// A writer of a part of a statement executed in `db` to `out`.
    pub(super) fn new(db: &'a Db, out: &'a mut Vec<u8>) -> Writer<'a> {
        Writer { db, out, ranked: Vec::new(), rows: false }
    }

    /// Writes `plan`, `depth` below its part's top. None if it holds
    /// anything a member cannot run alone. The nodes it may hold are those
    /// `tables` found, so another is none here.
    pub(super) fn plan(&mut self, plan: &Plan, depth: usize) -> Option<()> {
        let deeper = deeper(depth)?;
        if let Plan::SeqScan { .. } | Plan::IndexScan { .. } = plan {
            return self.scan(plan);
        }
        if let Plan::Nearest(read) = plan {
            return self.nearest(read);
        }
        if let Plan::Filter { cond, detail, est, of_read, input } = plan {
            self.out.put_u8(FILTER);
            self.cond(cond, deeper)?;
            self.out.put_str(detail);
            self.float(*est);
            self.flag(*of_read);
            return self.plan(input, deeper);
        }
        if let Plan::Project { exprs, detail, input } = plan {
            self.out.put_u8(PROJECT);
            self.exprs(exprs, deeper)?;
            self.out.put_str(detail);
            return self.plan(input, deeper);
        }
        if let Plan::Counted(c) = plan {
            self.out.put_u8(COUNTED);
            return self.plan(&c.input, deeper);
        }
        if let Plan::Values { rows, detail } = plan {
            self.out.put_u8(VALUES);
            self.count(rows.len())?;
            rows.iter().try_for_each(|row| self.exprs(row, deeper))?;
            self.out.put_str(detail);
            return Some(());
        }
        if let Plan::Unnest(u) = plan {
            return self.lateral(u, deeper);
        }
        if self.rows {
            return self.ordered(plan, deeper);
        }
        self.join(plan, deeper)
    }

    /// Writes `plan`, a table's scan or an index scan.
    fn scan(&mut self, plan: &Plan) -> Option<()> {
        if let Plan::SeqScan { table, columns, rows, cost, order, backward, most, located, .. } = plan {
            self.out.put_u8(SCAN);
            put_name(self.out, table);
            self.positions(columns)?;
            self.out.put_u64(u64::try_from(*rows).ok()?);
            self.float(*cost);
            self.positions(order)?;
            self.flag(*backward);
            self.out.put_u8(u8::from(most.is_some()));
            if let Some(most) = most {
                self.out.put_u64(u64::try_from(*most).ok()?);
            }
            self.flag(*located);
            return Some(());
        }
        let Plan::IndexScan {
            table,
            index,
            method,
            probe,
            slots,
            runs,
            reverse,
            columns,
            detail,
            est,
            cost,
            covering,
            located,
            decided,
            ..
        } = plan
        else {
            return None;
        };
        // A run-time constant's value is a subquery's, which no member runs
        // (RULES.md D4111).
        if !runs.is_empty() {
            return None;
        }
        // A lateral step's query keeps its slots, placed as each row runs.
        let placed = if self.rows { std::borrow::Cow::Borrowed(probe) } else { self.db.probe(probe, slots).ok()? };
        self.out.put_u8(INDEX_SCAN);
        put_name(self.out, table);
        self.out.put_str(index);
        self.out.put_str(method);
        self.probe(&placed)?;
        self.flag(*reverse);
        self.positions(columns)?;
        self.out.put_str(detail);
        self.float(*est);
        self.float(*cost);
        self.flag(*covering);
        self.flag(*located);
        self.flag(decided.is_some());
        if let Some(decided) = decided {
            self.cond(&decided.cond, 1)?;
            self.position(decided.column)?;
        }
        if self.rows {
            return self.probe_slots(slots);
        }
        Some(())
    }

    /// Writes `plan`, a join or an append, its inputs `deeper` below the
    /// part's top. None of any other node.
    fn join(&mut self, plan: &Plan, deeper: usize) -> Option<()> {
        if let Plan::HashJoin { left, right, keys, detail, est } = plan {
            self.out.put_u8(HASH_JOIN);
            self.plan(left, deeper)?;
            self.plan(right, deeper)?;
            self.keys(keys)?;
            self.out.put_str(detail);
            self.float(*est);
            return Some(());
        }
        if let Plan::OuterJoin { .. } = plan {
            return self.outer(plan, deeper);
        }
        if let Plan::SemiJoin(s) = plan {
            return self.semi(s, deeper);
        }
        let Plan::Append { left, right, est } = plan else { return None };
        self.out.put_u8(APPEND);
        self.plan(left, deeper)?;
        self.plan(right, deeper)?;
        self.float(*est);
        Some(())
    }

    /// Writes `plan`, an outer join.
    fn outer(&mut self, plan: &Plan, deeper: usize) -> Option<()> {
        let Plan::OuterJoin { kind, left, right, keys, cond, widths, detail, est } = plan else { return None };
        self.out.put_u8(OUTER_JOIN);
        self.out.put_u8(match kind {
            OuterJoin::Left => 0,
            OuterJoin::Right => 1,
            OuterJoin::Full => 2,
        });
        self.plan(left, deeper)?;
        self.plan(right, deeper)?;
        self.keys(keys)?;
        self.some_cond(cond.as_ref(), deeper)?;
        self.widths(*widths)?;
        self.out.put_str(detail);
        self.float(*est);
        Some(())
    }

    /// Writes the semi join or antijoin `s`.
    fn semi(&mut self, s: &SemiJoin, deeper: usize) -> Option<()> {
        self.out.put_u8(SEMI_JOIN);
        self.flag(s.anti);
        self.out.put_u8(match s.method {
            SemiMethod::Hash => 0,
            SemiMethod::BuildLeft => 1,
            SemiMethod::Nested => 2,
        });
        self.plan(&s.left, deeper)?;
        self.plan(&s.right, deeper)?;
        self.keys(&s.keys)?;
        self.some_cond(s.cond.as_ref(), deeper)?;
        self.widths(s.widths)?;
        self.out.put_str(&s.detail);
        self.float(s.est);
        Some(())
    }

    /// Writes `cond` if given, after whether it is.
    fn some_cond(&mut self, cond: Option<&Cond>, depth: usize) -> Option<()> {
        self.out.put_u8(u8::from(cond.is_some()));
        cond.map_or(Some(()), |c| self.cond(c, depth))
    }

    /// Writes `exprs`, their count first.
    fn exprs(&mut self, exprs: &[Expr], depth: usize) -> Option<()> {
        self.count(exprs.len())?;
        exprs.iter().try_for_each(|e| self.expr(e, depth))
    }

    /// Writes a join's keys.
    fn keys(&mut self, keys: &[JoinKey]) -> Option<()> {
        self.count(keys.len())?;
        for key in keys {
            self.position(key.left)?;
            self.position(key.right)?;
            self.flag(key.nulls);
        }
        Some(())
    }

    /// Writes the degrees of a join's operands.
    fn widths(&mut self, (left, right): (usize, usize)) -> Option<()> {
        self.position(left)?;
        self.position(right)
    }

    /// Writes `positions`, their count first.
    fn positions(&mut self, positions: &[usize]) -> Option<()> {
        self.count(positions.len())?;
        positions.iter().try_for_each(|&p| self.position(p))
    }

    /// Writes a column's position, or a count, as u32.
    pub(super) fn position(&mut self, n: usize) -> Option<()> {
        self.out.put_u32(u32::try_from(n).ok()?);
        Some(())
    }

    /// Writes a count, as u32.
    pub(super) fn count(&mut self, n: usize) -> Option<()> {
        self.position(n)
    }

    /// Writes a flag.
    pub(super) fn flag(&mut self, flag: bool) {
        self.out.put_u8(u8::from(flag));
    }

    /// Writes an estimate, its IEEE-754 bits.
    fn float(&mut self, f: f64) {
        self.out.put_u64(f.to_bits());
    }
}

/// A part's bytes being read, as a member's state `db` holds what they
/// name. It makes each counted operator's count anew.
pub(super) struct Reading<'a> {
    pub(super) db: &'a State,
    tables: &'a [Read],
    counts: Vec<Arc<NodeCount>>,
    /// \[DESIGN\] (RULES.md D1605) Whether it reads a lateral step's
    /// query, whose slots stay slots (`lateral.rs`).
    pub(super) rows: bool,
}

impl<'a> Reading<'a> {
    /// A reading of a part that reads `tables` in `db`.
    pub(super) fn new(db: &'a State, tables: &'a [Read]) -> Reading<'a> {
        Reading { db, tables, counts: Vec::new(), rows: false }
    }

    /// The counts it made, in the order it read their operators.
    pub(super) fn counts(self) -> Vec<Arc<NodeCount>> {
        self.counts
    }

    /// The plan `r` holds next, `depth` below its part's top.
    ///
    /// # Errors
    ///
    /// As `fragment::decode`.
    pub(super) fn plan(&mut self, r: &mut Reader<'_>, depth: usize) -> Result<Plan> {
        let deeper = deeper(depth).ok_or_else(|| r.corrupt("its plan is nested too deep"))?;
        Ok(match r.u8()? {
            SCAN => self.scan(r)?,
            INDEX_SCAN => self.index_scan(r)?,
            nearest::NEAREST => self.nearest(r)?,
            FILTER => {
                let (cond, detail, est, of_read) = (self.cond(r, deeper)?, r.str()?, float(r)?, flag(r)?);
                Plan::Filter { cond, detail, est, of_read, input: Box::new(self.plan(r, deeper)?) }
            }
            PROJECT => {
                let (exprs, detail) = (self.exprs(r, deeper)?, r.str()?);
                Plan::Project { exprs, detail, input: Box::new(self.plan(r, deeper)?) }
            }
            COUNTED => {
                let count = Arc::new(NodeCount::default());
                self.counts.push(Arc::clone(&count));
                Plan::Counted(Box::new(crate::physical::Counted { count, input: self.plan(r, deeper)? }))
            }
            VALUES => {
                let mut rows = Vec::new();
                for _ in 0..r.u32()? {
                    rows.push(self.exprs(r, deeper)?);
                }
                Plan::Values { rows, detail: r.str()? }
            }
            HASH_JOIN => {
                let (left, right) = (Box::new(self.plan(r, deeper)?), Box::new(self.plan(r, deeper)?));
                Plan::HashJoin { left, right, keys: keys(r)?, detail: r.str()?, est: float(r)? }
            }
            OUTER_JOIN => self.outer_join(r, deeper)?,
            SEMI_JOIN => self.semi_join(r, deeper)?,
            APPEND => {
                let (left, right) = (Box::new(self.plan(r, deeper)?), Box::new(self.plan(r, deeper)?));
                Plan::Append { left, right, est: float(r)? }
            }
            lateral::LATERAL => self.lateral(r, deeper)?,
            lateral::SORT => self.sort(r, deeper)?,
            lateral::LIMIT => self.limit(r, deeper)?,
            lateral::GROUP => self.grouping(r, deeper)?,
            tag => return Err(r.corrupt(&format!("no node of a plan has tag {tag}"))),
        })
    }

    /// A table's scan, as `Writer::scan` wrote it.
    fn scan(&self, r: &mut Reader<'_>) -> Result<Plan> {
        let (table, columns) = (self.table(r)?, positions(r)?);
        let (rows, cost, order, backward) = (row_count(r)?, float(r)?, positions(r)?, flag(r)?);
        let most = if flag(r)? { Some(row_count(r)?) } else { None };
        Ok(Plan::SeqScan { watch: crate::physical::Watch::default(), table, columns, rows, cost, order, backward, most, located: flag(r)? })
    }

    /// An index scan, as `Writer::scan` wrote it.
    fn index_scan(&mut self, r: &mut Reader<'_>) -> Result<Plan> {
        let (table, index, method) = (self.table(r)?, r.str()?, r.str()?);
        if self.db.catalog.index(&index).is_none_or(|ix| ix.table != table) {
            return Err(missing(&format!("index {index} of the table {table}")));
        }
        let (probe, reverse, columns, detail) = (probe::probe(self, r)?, flag(r)?, positions(r)?, r.str()?);
        let (est, cost, covering, located) = (float(r)?, float(r)?, flag(r)?, flag(r)?);
        let decided = if flag(r)? { Some(Box::new(Decided { cond: self.cond(r, 1)?, column: position(r)? })) } else { None };
        let slots = if self.rows { self.probe_slots(r)? } else { Vec::new() };
        Ok(Plan::IndexScan {
            watch: crate::physical::Watch::default(),
            table,
            index,
            method,
            probe,
            slots,
            runs: Vec::new(),
            reverse,
            columns,
            detail,
            est,
            cost,
            covering,
            located,
            decided,
        })
    }

    /// An outer join, as `Writer::join` wrote it.
    fn outer_join(&mut self, r: &mut Reader<'_>, deeper: usize) -> Result<Plan> {
        let kind = match r.u8()? {
            0 => OuterJoin::Left,
            1 => OuterJoin::Right,
            2 => OuterJoin::Full,
            tag => return Err(r.corrupt(&format!("no outer join has kind {tag}"))),
        };
        let (left, right) = (Box::new(self.plan(r, deeper)?), Box::new(self.plan(r, deeper)?));
        let (keys, cond) = (keys(r)?, self.some_cond(r, deeper)?);
        let widths = (position(r)?, position(r)?);
        Ok(Plan::OuterJoin { kind, left, right, keys, cond, widths, detail: r.str()?, est: float(r)? })
    }

    /// A semi join or antijoin, as `Writer::semi` wrote it.
    fn semi_join(&mut self, r: &mut Reader<'_>, deeper: usize) -> Result<Plan> {
        let anti = flag(r)?;
        let method = match r.u8()? {
            0 => SemiMethod::Hash,
            1 => SemiMethod::BuildLeft,
            2 => SemiMethod::Nested,
            tag => return Err(r.corrupt(&format!("no semi join has method {tag}"))),
        };
        let (left, right) = (self.plan(r, deeper)?, self.plan(r, deeper)?);
        let (keys, cond) = (keys(r)?, self.some_cond(r, deeper)?);
        let widths = (position(r)?, position(r)?);
        let (detail, est) = (r.str()?, float(r)?);
        Ok(Plan::SemiJoin(Box::new(SemiJoin { anti, method, left, right, keys, cond, widths, detail, est })))
    }

    /// A table a scan reads, one of those its part names.
    fn table(&self, r: &mut Reader<'_>) -> Result<QualifiedName> {
        let name = qualified(r)?;
        if self.tables.iter().all(|t| t.name != name) {
            return Err(r.corrupt(&format!("it scans the table {name}, which it does not name")));
        }
        Ok(name)
    }

    /// A condition if one was written, after whether it was.
    fn some_cond(&mut self, r: &mut Reader<'_>, depth: usize) -> Result<Option<Cond>> {
        if flag(r)? { self.cond(r, depth).map(Some) } else { Ok(None) }
    }

    /// Expressions, their count first.
    fn exprs(&mut self, r: &mut Reader<'_>, depth: usize) -> Result<Vec<Expr>> {
        let mut exprs = Vec::new();
        for _ in 0..r.u32()? {
            exprs.push(self.expr(r, depth)?);
        }
        Ok(exprs)
    }
}

/// Positions, their count first.
fn positions(r: &mut Reader<'_>) -> Result<Vec<usize>> {
    let mut positions = Vec::new();
    for _ in 0..r.u32()? {
        positions.push(position(r)?);
    }
    Ok(positions)
}

/// A join's keys, as `Writer::keys` wrote them.
fn keys(r: &mut Reader<'_>) -> Result<Vec<JoinKey>> {
    let mut keys = Vec::new();
    for _ in 0..r.u32()? {
        keys.push(JoinKey { left: position(r)?, right: position(r)?, nulls: flag(r)? });
    }
    Ok(keys)
}

/// A position or a count written as u32.
pub(super) fn position(r: &mut Reader<'_>) -> Result<usize> {
    let n = r.u32()?;
    usize::try_from(n).map_err(|_| r.corrupt("a position is too large"))
}

/// A count of rows written as u64.
fn row_count(r: &mut Reader<'_>) -> Result<usize> {
    let n = r.u64()?;
    usize::try_from(n).map_err(|_| r.corrupt("a count of rows is too large"))
}

/// A flag, 0 or 1.
pub(super) fn flag(r: &mut Reader<'_>) -> Result<bool> {
    match r.u8()? {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(r.corrupt(&format!("a flag is {other}, not 0 or 1"))),
    }
}

/// An estimate, its IEEE-754 bits.
fn float(r: &mut Reader<'_>) -> Result<f64> {
    Ok(f64::from_bits(r.u64()?))
}
