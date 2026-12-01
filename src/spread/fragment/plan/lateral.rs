//! \[DESIGN\] (RULES.md D1605) A lateral step in a part's bytes, its
//! query's plan with its slots, and the sorts and limits such a plan
//! holds. The step's input and expressions are written as any node's,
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
//!              its query's plan
//! 13 sort:     keys (count u32, each column u32, descending u8, nulls
//!              first u8, octets u8), detail (str), most (0, or 1, rows
//!              u64, ties u8), input
//! 14 limit:    offset (0, or 1 and an expr), fetch (0, or 1, count expr,
//!              percent u8, ties (0, or 1 and keys)), est f64, input
//! slots:       count u32, each place (u8 0 column u32, 1 key u32, 2 low,
//!              3 high, 4 a predicate's value, 5 a predicate's field u32),
//!              index u32, data type, at u32, expr (0, or 1 and an expr)
//! ```
//!
//! A limit's search and hints are not sent, as they choose a plan and the
//! member is given its plan chosen.

use std::sync::Arc;

use super::{Reading, Writer, deeper, flag, float, position, row_count};
use crate::bytes::{Put, Reader};
use crate::catalog::QualifiedName;
use crate::error::Result;
use crate::logical::{Fetch, Lateral, Limit, Most, Slot, SortKey, Unnest};
use crate::physical::{Place, Plan, ProbeSlot};
use crate::value::types::tags::data_type;

/// The tag of a lateral step.
pub(super) const LATERAL: u8 = 12;
/// The tag of a sort.
pub(super) const SORT: u8 = 13;
/// The tag of a limit.
pub(super) const LIMIT: u8 = 14;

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
    let (Plan::Filter { input, .. } | Plan::Project { input, .. } | Plan::Sort { input, .. } | Plan::Limit { input, .. }) = plan else {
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
        self.plan(&u.input, deeper)?;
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
        self.rows = true;
        let inner = self.plan(&lateral.inner, deeper);
        self.rows = false;
        inner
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
        let (width, cost, rows) = (position(r)?, float(r)?, float(r)?);
        self.rows = true;
        let inner = self.plan(r, deeper);
        self.rows = false;
        let lateral = Lateral { inner: inner?, slots, width, gathered: None, cost, rows };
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
