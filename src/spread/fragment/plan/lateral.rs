//! \[DESIGN\] (RULES.md D1605) A lateral step in a part's bytes, its
//! query's plan with its slots, and the sorts, limits and groupings such a plan
//! holds. The step's input and expressions are written as any node's, a
//! list of rows of constant expressions as their values,
//! the slots of its statement's `?`s placed with their values. Its query's
//! plan is written with its own slots left as slots, each a row slot
//! (`expr.rs`), which the member fills from each row it reads. An index
//! scan of that plan has its probe written as planned, its slots noted
//! after it, which the member places as each row runs.
//!
//! ```text
//! 12 lateral:  input, spread (count u32, each 0, or 1 and u32), outer
//!              (0, or 1 and a cond), names (count u32, each str), slots
//!              (count u32, each an expr), width u32, cost f64, rows f64,
//!              keyed u8, its query's plan
//! 13 sort:     keys (count u32, each column u32, descending u8, nulls
//!              first u8, octets u8), detail (str), most (0, or 1, rows
//!              u64, ties u8), input
//! 14 limit:    offset (0, or 1 and an expr), fetch (0, or 1, count expr,
//!              percent u8, ties (0, or 1 and keys)), est f64, input
//! 15 group:    groups (count u32, each column u32), set functions (count
//!              u32, each name str, argument (0, or 1 and an expr), result
//!              data type, label str), detail (str), est f64, streamed u8,
//!              input
//! slots:       count u32, each place (u8 0 column u32, 1 key u32, 2 low,
//!              3 high, 4 a predicate's value, 5 a predicate's field u32),
//!              index u32, data type, at u32, expr (0, or 1 and an expr)
//! ```
//!
//! A limit's search and hints are not sent, as they choose a plan and the
//! member is given its plan chosen. A grouping goes only of the standard
//! set functions, COUNT, MAX, MIN, SUM and AVG, none of them DISTINCT or
//! filtered, of no collation but the default and no group made before
//! its rows, which the member finds by name among its own.

use std::sync::Arc;

use super::{Reading, Writer, deeper, flag, float, position, row_count};
use crate::bytes::{Put, Reader};
use crate::catalog::QualifiedName;
use crate::error::{Result, Warnings};
use crate::exec::{Heard, eval};
use crate::logical::{AggCall, Expr, Fetch, Lateral, Limit, Most, Slot, SortKey, Unnest};
use crate::physical::{Place, Plan, ProbeSlot};
use crate::value::types::tags::data_type;

/// The tag of a lateral step.
pub(super) const LATERAL: u8 = 12;
/// The tag of a sort.
pub(super) const SORT: u8 = 13;
/// The tag of a limit.
pub(super) const LIMIT: u8 = 14;
/// The tag of a grouping.
pub(super) const GROUP: u8 = 15;

/// Adds the tables a lateral step's query `plan` reads to `names`,
/// `depth` below its part's top. None if it holds a node no member runs
/// of it.
pub(super) fn inner_scanned<'p>(plan: &'p Plan, names: &mut Vec<&'p QualifiedName>, depth: usize) -> Option<()> {
    let deeper = deeper(depth)?;
    if let Plan::SeqScan { table, .. } | Plan::IndexScan { table, .. } = plan {
        names.push(table);
        return Some(());
    }
    if let Plan::Nearest(read) = plan {
        names.push(&read.table);
        return Some(());
    }
    let (Plan::Filter { input, .. }
    | Plan::Project { input, .. }
    | Plan::Sort { input, .. }
    | Plan::Limit { input, .. }
    | Plan::Aggregate { input, .. }) = plan
    else {
        return None;
    };
    inner_scanned(input, names, deeper)
}

impl Writer<'_> {
    /// Writes `u`, a lateral step, `deeper` below its part's top. None if
    /// it is no lateral step or a member cannot run it alone.
    pub(super) fn lateral(&mut self, u: &Unnest<Plan>, deeper: usize) -> Option<()> {
        let lateral = u.lateral.as_ref()?;
        if self.rows || u.json.is_some() || u.graph.is_some() {
            return None;
        }
        self.out.put_u8(LATERAL);
        self.input(&u.input, deeper)?;
        self.count(u.spread.len())?;
        for spread in &u.spread {
            self.flag(spread.is_some());
            if let Some(width) = spread {
                self.position(*width)?;
            }
        }
        self.flag(u.ordinality);
        self.out.put_u8(u8::from(u.outer.is_some()));
        if let Some(outer) = &u.outer {
            self.cond(outer, deeper)?;
        }
        self.count(u.names.len())?;
        u.names.iter().for_each(|name| self.out.put_str(name));
        self.count(lateral.slots.len())?;
        lateral.slots.iter().try_for_each(|e| self.expr(e, deeper))?;
        self.position(lateral.width)?;
        self.float(lateral.cost);
        self.float(lateral.rows);
        self.flag(lateral.keyed);
        self.rows = true;
        let inner = self.plan(&lateral.inner, deeper);
        self.rows = false;
        inner
    }

    /// Writes `input`, a lateral step's input. A list of rows of constant
    /// expressions, as a batch of query vectors is, goes as their values,
    /// each evaluated once here as the part's own split evaluates them
    /// (`exec/parallel/pipeline.rs`), so a member needs no function of
    /// theirs. None if one raises an error or a warning, which the part
    /// read here then raises in its turn.
    fn input(&mut self, input: &Plan, deeper: usize) -> Option<()> {
        let Plan::Values { rows, detail } = input else { return self.plan(input, deeper) };
        let warnings = Warnings::default();
        let value = |e: &Expr| eval(e, &Vec::new(), &Heard(&warnings)).ok().map(Expr::Const);
        let values = rows.iter().map(|row| row.iter().map(value).collect()).collect::<Option<Vec<Vec<Expr>>>>()?;
        if warnings.take().is_some() {
            return None;
        }
        self.plan(&Plan::Values { rows: values, detail: detail.clone() }, deeper)
    }

    /// Writes `plan`, a sort or a limit of a lateral step's query.
    pub(super) fn ordered(&mut self, plan: &Plan, deeper: usize) -> Option<()> {
        if let Plan::Sort { keys, detail, input, most } = plan {
            self.out.put_u8(SORT);
            self.sort_keys(keys)?;
            self.out.put_str(detail);
            self.flag(most.is_some());
            if let Some(most) = most {
                self.out.put_u64(u64::try_from(most.rows).ok()?);
                self.flag(most.ties);
            }
            return self.plan(input, deeper);
        }
        if let Plan::Aggregate { .. } = plan {
            return self.grouping(plan, deeper);
        }
        let Plan::Limit { limit, input, est } = plan else { return None };
        self.out.put_u8(LIMIT);
        self.flag(limit.offset.is_some());
        if let Some(offset) = &limit.offset {
            self.expr(offset, deeper)?;
        }
        self.flag(limit.fetch.is_some());
        if let Some(fetch) = &limit.fetch {
            self.expr(&fetch.count, deeper)?;
            self.flag(fetch.percent);
            self.flag(fetch.ties.is_some());
            if let Some(ties) = &fetch.ties {
                self.sort_keys(ties)?;
            }
        }
        self.float(*est);
        self.plan(input, deeper)
    }

    /// Writes `plan`, a grouping of a lateral step's query. None if it is
    /// no grouping a member runs alone (as the module's documentation
    /// says).
    fn grouping(&mut self, plan: &Plan, deeper: usize) -> Option<()> {
        let Plan::Aggregate { groups, collations, aggs, seeds, detail, input, est, streamed, first } = plan else { return None };
        if !seeds.is_empty() || first.is_some() || collations.iter().any(Option::is_some) {
            return None;
        }
        self.out.put_u8(GROUP);
        self.count(groups.len())?;
        groups.iter().try_for_each(|g| self.position(*g))?;
        self.count(aggs.len())?;
        for agg in aggs {
            let simple = !agg.distinct && agg.filter.is_none() && agg.distribution.is_none();
            if !simple || self.db.functions.standard(&agg.func).is_none() {
                return None;
            }
            self.out.put_str(agg.func.0.name());
            self.flag(agg.arg.is_some());
            if let Some(arg) = &agg.arg {
                self.expr(arg, deeper)?;
            }
            self.data_type(&agg.result)?;
            self.out.put_str(&agg.label);
        }
        self.out.put_str(detail);
        self.float(*est);
        self.flag(*streamed);
        self.plan(input, deeper)
    }

    /// Writes sort keys.
    fn sort_keys(&mut self, keys: &[SortKey]) -> Option<()> {
        self.count(keys.len())?;
        for key in keys {
            self.position(key.column)?;
            self.flag(key.descending);
            self.flag(key.nulls_first);
            self.flag(key.octets);
        }
        Some(())
    }

    /// Writes the slots of an index scan's probe of a lateral step's query.
    pub(super) fn probe_slots(&mut self, slots: &[ProbeSlot]) -> Option<()> {
        self.count(slots.len())?;
        for s in slots {
            let (tag, at) = match s.place {
                Place::Column(at) => (0, Some(at)),
                Place::Key(at) => (1, Some(at)),
                Place::Low => (2, None),
                Place::High => (3, None),
                Place::PredicateValue => (4, None),
                Place::PredicateField(at) => (5, Some(at)),
            };
            self.out.put_u8(tag);
            if let Some(at) = at {
                self.position(at)?;
            }
            self.position(s.slot.index)?;
            self.data_type(&s.slot.data_type)?;
            self.position(s.slot.at)?;
            self.flag(s.expr.is_some());
            if let Some(expr) = &s.expr {
                self.expr(expr, 1)?;
            }
        }
        Some(())
    }
}

impl Reading<'_> {
    /// A lateral step, as `Writer::lateral` wrote it.
    pub(super) fn lateral(&mut self, r: &mut Reader<'_>, deeper: usize) -> Result<Plan> {
        if self.rows {
            return Err(r.corrupt("a lateral step's query holds another"));
        }
        let input = self.plan(r, deeper)?;
        let mut spread = Vec::new();
        for _ in 0..r.u32()? {
            spread.push(if flag(r)? { Some(position(r)?) } else { None });
        }
        let ordinality = flag(r)?;
        let outer = if flag(r)? { Some(self.cond(r, deeper)?) } else { None };
        let mut names = Vec::new();
        for _ in 0..r.u32()? {
            names.push(r.str()?);
        }
        let slots = self.exprs(r, deeper)?;
        let (width, cost, rows, keyed) = (position(r)?, float(r)?, float(r)?, flag(r)?);
        self.rows = true;
        let inner = self.plan(r, deeper);
        self.rows = false;
        let lateral = Lateral { inner: inner?, slots, width, gathered: None, cost, rows, keyed };
        let u = Unnest {
            collections: Vec::new(),
            spread,
            ordinality,
            outer,
            names,
            input,
            json: None,
            graph: None,
            lateral: Some(Arc::new(lateral)),
        };
        Ok(Plan::Unnest(Box::new(u)))
    }

    /// A sort, as `Writer::ordered` wrote it.
    pub(super) fn sort(&mut self, r: &mut Reader<'_>, deeper: usize) -> Result<Plan> {
        if !self.rows {
            return Err(r.corrupt("a sort outside a lateral step's query"));
        }
        let (keys, detail) = (sort_keys(r)?, r.str()?);
        let most = if flag(r)? { Some(Most { rows: row_count(r)?, ties: flag(r)? }) } else { None };
        Ok(Plan::Sort { keys, detail, input: Box::new(self.plan(r, deeper)?), most })
    }

    /// A limit, as `Writer::ordered` wrote it.
    pub(super) fn limit(&mut self, r: &mut Reader<'_>, deeper: usize) -> Result<Plan> {
        if !self.rows {
            return Err(r.corrupt("a limit outside a lateral step's query"));
        }
        let offset = if flag(r)? { Some(self.expr(r, deeper)?) } else { None };
        let fetch = if flag(r)? {
            let (count, percent) = (self.expr(r, deeper)?, flag(r)?);
            let ties = if flag(r)? { Some(sort_keys(r)?) } else { None };
            Some(Fetch { count, percent, ties, search: crate::logical::Search::default(), hints: Box::default() })
        } else {
            None
        };
        let est = float(r)?;
        Ok(Plan::Limit { limit: Limit { offset, fetch }, input: Box::new(self.plan(r, deeper)?), est })
    }

    /// A grouping, as `Writer::grouping` wrote it.
    pub(super) fn grouping(&mut self, r: &mut Reader<'_>, deeper: usize) -> Result<Plan> {
        if !self.rows {
            return Err(r.corrupt("a grouping outside a lateral step's query"));
        }
        let mut groups = Vec::new();
        for _ in 0..r.u32()? {
            groups.push(position(r)?);
        }
        let mut aggs = Vec::new();
        for _ in 0..r.u32()? {
            aggs.push(self.set_function(r, deeper)?);
        }
        let (detail, est, streamed) = (r.str()?, float(r)?, flag(r)?);
        let input = Box::new(self.plan(r, deeper)?);
        let collations = vec![None; groups.len()];
        Ok(Plan::Aggregate { groups, collations, aggs, seeds: Vec::new(), detail, input, est, streamed, first: None })
    }

    /// A standard set function of a grouping, found by its name.
    fn set_function(&mut self, r: &mut Reader<'_>, deeper: usize) -> Result<AggCall> {
        let name = r.str()?;
        let func = self.db.functions.aggregate(&name).filter(|f| self.db.functions.standard(f).is_some());
        let Some(func) = func else { return Err(r.corrupt(&format!("{name} is no standard set function"))) };
        let arg = if flag(r)? { Some(self.expr(r, deeper)?) } else { None };
        let (result, label) = (data_type(r)?, r.str()?);
        Ok(AggCall { func, arg, distinct: false, filter: None, distribution: None, result, label })
    }

    /// The slots of an index scan's probe of a lateral step's query.
    pub(super) fn probe_slots(&mut self, r: &mut Reader<'_>) -> Result<Vec<ProbeSlot>> {
        let mut slots = Vec::new();
        for _ in 0..r.u32()? {
            let place = match r.u8()? {
                0 => Place::Column(position(r)?),
                1 => Place::Key(position(r)?),
                2 => Place::Low,
                3 => Place::High,
                4 => Place::PredicateValue,
                5 => Place::PredicateField(position(r)?),
                tag => return Err(r.corrupt(&format!("no place of a probe's slot has tag {tag}"))),
            };
            let slot = Slot { index: position(r)?, data_type: data_type(r)?, at: position(r)? };
            let expr = if flag(r)? { Some(Box::new(self.expr(r, 1)?)) } else { None };
            slots.push(ProbeSlot { place, slot, expr });
        }
        Ok(slots)
    }
}

/// Sort keys, as `Writer::sort_keys` wrote them.
fn sort_keys(r: &mut Reader<'_>) -> Result<Vec<SortKey>> {
    let mut keys = Vec::new();
    for _ in 0..r.u32()? {
        keys.push(SortKey { column: position(r)?, descending: flag(r)?, nulls_first: flag(r)?, octets: flag(r)? });
    }
    Ok(keys)
}
