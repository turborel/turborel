//! \[DESIGN\] A correlated subquery's plan kept across its runs (RULES.md
//! D675).
//!
//! A run binds the subquery's outer values as constants (`Subquery::bound`),
//! then optimizes and plans it as any query, so an index answers a
//! correlated comparison. The runner also plans it with each outer
//! reference a slot (`Expr::Dynamic`) of the type of its first value's kind
//! (`slot_type`), optimized once. Each of its first runs plans that with
//! its values, so its paths are chosen by them and its probes hold the
//! slots (`physical/kept.rs`). It then runs the plan made with its values.
//!
//! A plan with slots that is one probe of a whole unique key is kept at
//! once. Any other is kept once `LEARNED_RUNS` runs in a row make both
//! plans one shape, as a prepared query learns its plan (RULES.md D45,
//! `db/prepared/plans`). Each later run fills the plan kept with its
//! values as they are, as binding them would hold them, and runs it. No
//! rule or planner runs again.
//!
//! A subquery whose plans keep changing is planned at each run after
//! `MOST_LEARNING_RUNS`. One whose outer value is of a kind no index places
//! as it is, or whose plan holds slots of its own, is planned at each run
//! from the first. A run whose value is null, or of another kind than its
//! slot's, is planned alone. Null values say nothing of their kind, so a
//! subquery learns from its first run with none. A subquery decorrelated
//! after fewer runs than `MOST_LEARNING_RUNS`
//! (EXECUTOR.DECORRELATE_AFTER_RUNS) is planned at each run until then, as
//! its learning would cost more runs than it saves.
//!
//! A plan kept is shared by the runners of its statement's executions and
//! lent to each run, never copied but to be filled (RULES.md D900). One
//! that is a point read is run as one (`pointed.rs`).

use std::collections::HashMap;
use std::fmt;
use std::mem::discriminant;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use super::super::{PointRead, RowIter, execute, point_operations};
use super::Runner;
use crate::db::prepared::{Learned, Learning, MOST_LEARNING_RUNS};
use crate::logical::{Decorrelated, Expr, LogicalPlan, Slot, Subquery, filled, map_plan_exprs};
use crate::optimizer::RuleContext;
use crate::optimizer::prepared::budget;
use crate::physical::{PhysicalPlanner, Plan, Seen, filled_plan_as_is, keepable};
use crate::settings::{DECORRELATE_AFTER_RUNS, KEEP_SUBQUERY_PLANS};
use crate::value::datetime::Moment;
use crate::value::{
    CharUnits, DOUBLE_PRECISION, DataType, MAX_BINARY_LENGTH, MAX_CHARACTER_LENGTH, MAX_DECFLOAT_PRECISION, MAX_EXACT_PRECISION, Spelled,
    Value,
};

/// What the runner keeps of a correlated subquery's plan.
#[derive(Default)]
pub(super) enum Planned {
    /// Not planned with slots, as no run had outer values of a known kind.
    #[default]
    Untried,
    /// Its plan with slots, learning.
    Learning(Box<Slotted>, Learning),
    /// Its plan with slots, and its physical plan with slots, kept, shared
    /// by every runner that settled it or found it settled.
    Kept(Arc<KeptRun>),
    /// Planned at each run.
    Varies,
}

impl Planned {
    /// It again, once it is kept or planned at each run. A plan kept is
    /// shared, not copied.
    fn settled(&self) -> Option<Planned> {
        match self {
            Planned::Kept(kept) => Some(Planned::Kept(Arc::clone(kept))),
            Planned::Varies => Some(Planned::Varies),
            Planned::Untried | Planned::Learning(..) => None,
        }
    }
}

/// \[DESIGN\] A correlated subquery's plan kept. It holds its plan with
/// slots, its physical plan with slots, and the point read that plan is,
/// if it is one, found the first time a run asks (RULES.md D900).
pub(super) struct KeptRun {
    slotted: Slotted,
    plan: Plan,
    point: OnceLock<Option<PointRead>>,
    /// How its subquery is decorrelated, if it can be, found the first
    /// time a runner asks (`probed.rs`).
    decorrelated: OnceLock<Option<Arc<Decorrelated>>>,
    /// Whether its plan is one probe of a whole unique key, found the
    /// first time a runner asks (`probed.rs`, RULES.md D1046).
    probe: OnceLock<bool>,
}

impl KeptRun {
    /// `plan`, the physical plan of `slotted`, kept.
    fn of(slotted: Slotted, plan: Plan) -> Planned {
        let (point, decorrelated, probe) = (OnceLock::new(), OnceLock::new(), OnceLock::new());
        Planned::Kept(Arc::new(KeptRun { slotted, plan, point, decorrelated, probe }))
    }

    /// How `subquery`, whose plan it keeps, is decorrelated, if it can be
    /// (`Subquery::decorrelated`), found once.
    pub(super) fn decorrelated(&self, subquery: &Subquery) -> Option<Arc<Decorrelated>> {
        self.decorrelated.get_or_init(|| subquery.decorrelated().map(Arc::new)).clone()
    }

    /// Whether its plan is one probe of a whole unique key in `st`
    /// (`physical::keepable`), as a plan kept at its first run is, and
    /// one learned over its runs need not be (RULES.md D1046).
    pub(super) fn probes(&self, st: &crate::db::State) -> bool {
        *self.probe.get_or_init(|| keepable(&self.plan, st))
    }

    /// Whether `outer` are values its slots take (`Slotted::fits`).
    pub(super) fn fits(&self, outer: &[Value]) -> bool {
        self.slotted.fits(outer)
    }

    /// The point read its plan is, if it is one and `st` runs point
    /// operations (RULES.md D752), as `physical::Kept::point` finds a
    /// kept statement's.
    pub(super) fn point(&self, st: &crate::db::State) -> Option<&PointRead> {
        if !point_operations(st) {
            return None;
        }
        self.point.get_or_init(|| PointRead::of(&self.plan, st)).as_ref()
    }
}

/// \[DESIGN\] What a kept plan's correlated subqueries settled, by their
/// identities, kept across its executions (RULES.md D793). Each
/// execution's runner is its own, so one would otherwise plan each
/// subquery again at its first run.
#[derive(Default)]
pub struct KeptSubqueries(Mutex<HashMap<u64, Planned>>);

impl fmt::Debug for KeptSubqueries {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("KeptSubqueries")
    }
}

impl KeptSubqueries {
    /// What the subquery `at` settled, if it did.
    pub(super) fn get(&self, at: u64) -> Option<Planned> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).get(&at).and_then(Planned::settled)
    }

    /// `planned` kept as the subquery `at`'s, once it is settled. A map a
    /// panic poisoned is used as it is, as each entry is whole.
    fn put(&self, at: u64, planned: &Planned) {
        if let Some(settled) = planned.settled() {
            self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(at, settled);
        }
    }
}

/// A subquery's plan, each outer reference a slot, optimized, with the
/// slots' types of its first outer values, none of which was null.
pub(super) struct Slotted {
    types: Vec<DataType>,
    plan: LogicalPlan,
}

impl Slotted {
    /// Whether `outer` are values of its slots' kinds, none null. A kept
    /// plan holds a value of its slot's kind as binding it would. An index
    /// places every value of a kind its column takes as it is, whatever
    /// its precision, scale or length (`physical/probe.rs`), so the kind
    /// alone is checked, and a value of another kind has its run planned.
    /// A null is planned too. Bound, a comparison with it is unknown and
    /// reads nothing, where a probe by it would find the rows whose key
    /// is null.
    fn fits(&self, outer: &[Value]) -> bool {
        outer.len() == self.types.len()
            && outer.iter().zip(&self.types).all(|(v, t)| slot_type(v).is_some_and(|own| discriminant(&own) == discriminant(t)))
    }
}

/// \[DESIGN\] The type of the slot of an outer reference whose value is
/// `v`, of its kind and as wide as it is. Its value is placed as it is
/// (`Placing::AsIs`), so the type tells only whether an index places it
/// so (`placed_as_is`), and stands for it as the planner estimates. It is
/// none of a null, whose kind is unknown, and of a kind no index places so.
pub(crate) fn slot_type(v: &Value) -> Option<DataType> {
    Some(match v {
        Value::Char(_) => DataType::Varying { length: MAX_CHARACTER_LENGTH, units: CharUnits::Characters },
        Value::Exact(d) => DataType::Exact { precision: MAX_EXACT_PRECISION, scale: d.scale, spelled: Spelled::Numeric },
        Value::Approx(_) => DataType::Approximate { precision: DOUBLE_PRECISION, spelled: Spelled::DoublePrecision },
        Value::DecFloat(_) => DataType::DecFloat { precision: MAX_DECFLOAT_PRECISION },
        Value::Binary(_) => DataType::VarBinary { length: MAX_BINARY_LENGTH },
        Value::Bool(_) => DataType::Boolean,
        Value::Datetime(d) => {
            let precision = u32::from(d.precision);
            match d.moment {
                Moment::Date => DataType::Date,
                Moment::Time => DataType::Time { precision, zoned: d.zoned },
                Moment::Timestamp => DataType::Timestamp { precision, zoned: d.zoned },
            }
        }
        Value::Interval(i) => DataType::Interval(i.qualifier),
        Value::Null
        | Value::Lob(_)
        | Value::Array(_)
        | Value::Multiset(_)
        | Value::Row(_)
        | Value::Structured(_)
        | Value::Reference(_)
        | Value::Json(_)
        | Value::Xml(_)
        | Value::Extension(_) => return None,
    })
}

/// `e`, each outer reference the slot `places` gives its place, of its
/// type of `types`.
fn slotted(e: Expr, types: &[DataType], places: &[usize]) -> Expr {
    if let Expr::Outer(at, name) = e {
        let index = places.get(at).copied().unwrap_or(at);
        return types.get(index).map_or(Expr::Outer(at, name), |t| Expr::Dynamic(Slot { index, data_type: t.clone(), at: 0 }));
    }
    e.map_children(&mut |child| slotted(child, types, places))
}

/// \[DESIGN\] The slot of each of the outer expressions `outer`, the
/// first's of those naming the same column, outer reference or slot, so a
/// variable named twice is one slot of the plan and one value, as of a
/// kept program's leaf (RULES.md D418). A range between a variable less a
/// constant and the variable is then one slot's, whose width the
/// planner reads with no value at hand (D892).
pub(super) fn places(outer: &[Expr]) -> Vec<usize> {
    let named = |e: &Expr| -> Option<(u8, usize)> {
        if let Expr::Dynamic(slot) = e {
            return Some((0, slot.index));
        }
        if let Expr::Column(at) = e {
            return Some((1, *at));
        }
        if let Expr::Outer(at, _) = e {
            return Some((2, *at));
        }
        None
    };
    let found: Vec<Option<(u8, usize)>> = outer.iter().map(named).collect();
    found.iter().enumerate().map(|(at, n)| n.and_then(|n| found.iter().position(|m| *m == Some(n))).unwrap_or(at)).collect()
}

impl Runner {
    /// `plan` optimized.
    fn optimized(&self, plan: LogicalPlan) -> LogicalPlan {
        self.db.optimizer.optimize(plan, &RuleContext { db: &self.db, seen: &Seen::default() }).0
    }

    /// The rows of a run of `subquery` for `outer`, by the plan it keeps,
    /// filled, or planned with them. With no outer values it is its only
    /// run, and with EXECUTOR.KEEP_SUBQUERY_PLANS OFF it is planned with them.
    pub(super) fn per_run(&self, subquery: &Subquery, outer: &[Value], limit: Option<usize>) -> RowIter {
        if outer.is_empty() {
            let ahead = self.ready.borrow_mut().remove(&subquery.id());
            let Some(plan) = ahead else { return self.run_once(subquery.bound(outer), limit.is_none()) };
            let run = crate::physical::parallel_run((&self.db, &Seen::default()), plan, limit.is_none());
            return execute(run, &self.db, self.tx);
        }
        if !self.db.settings.is_on(KEEP_SUBQUERY_PLANS) {
            return self.run(subquery.bound(outer));
        }
        let at = subquery.id();
        let mut was = self.seen.borrow_mut().get_mut(&at).map(|s| std::mem::take(&mut s.planned)).unwrap_or_default();
        // Of a kept plan, as its earlier executions settled it (RULES.md D793).
        let kept = self.db.subqueries();
        if let (Planned::Untried, Some(settled)) = (&was, kept.and_then(|k| k.get(at))) {
            was = settled;
        }
        let fresh = matches!(was, Planned::Untried | Planned::Learning(..));
        let (plan, now) = self.planned(subquery, outer, was);
        if let (true, Some(k)) = (fresh, kept) {
            k.put(at, &now);
        }
        self.seen.borrow_mut().entry(at).or_default().planned = now;
        execute(plan, &self.db, self.tx)
    }

    /// \[DESIGN\] (RULES.md D1128) The rows of `plan`, that of a subquery
    /// run once for its statement, one with no outer reference or one
    /// decorrelated. It is optimized and planned as `run` plans it, then its
    /// parts marked to run in parallel and its chains given predicate
    /// transfer, as a statement's are (`db/compiled.rs`), if `all` its
    /// rows are read or it reads its input whole before its first row
    /// (`physical::parallel_run`). The statement's thread runs it, as no
    /// part's worker evaluates a subquery (`physical/parallel.rs`).
    pub(super) fn run_once(&self, plan: LogicalPlan, all: bool) -> RowIter {
        let seen = Seen::default();
        let (optimized, _) = self.db.optimizer.optimize(plan, &RuleContext { db: &self.db, seen: &seen });
        let planned = PhysicalPlanner::new(&self.db).plan_seeing(&optimized, Some(&seen));
        execute(crate::physical::parallel_run((&self.db, &seen), planned, all), &self.db, self.tx)
    }

    /// \[DESIGN\] (RULES.md D1129) The physical plan of `subquery`, one
    /// with no outer reference, made ahead of its run as `run_once` makes
    /// it, its parts not yet marked. The filter holding it looks through it
    /// for the groupings its input computes too (`exec/shared.rs`).
    pub(in crate::exec) fn planned_ahead(&self, subquery: &Subquery) -> Plan {
        let seen = Seen::default();
        let (optimized, _) = self.db.optimizer.optimize(subquery.bound(&[]), &RuleContext { db: &self.db, seen: &seen });
        PhysicalPlanner::new(&self.db).plan_seeing(&optimized, Some(&seen))
    }

    /// Keeps `plan`, made ahead of the subquery `id`, for its run.
    pub(in crate::exec) fn ready(&self, id: u64, plan: Plan) {
        self.ready.borrow_mut().insert(id, plan);
    }

    /// The physical plan of `subquery` for `outer`, by what `was` keeps of
    /// it, and what it keeps after this run.
    fn planned(&self, subquery: &Subquery, outer: &[Value], was: Planned) -> (Plan, Planned) {
        let custom = || PhysicalPlanner::new(&self.db).plan(&self.optimized(subquery.bound(outer)));
        match was {
            Planned::Varies => (custom(), Planned::Varies),
            Planned::Untried => self.untried(subquery, outer).unwrap_or_else(|untried| (custom(), untried)),
            Planned::Learning(slotted, learning) => {
                if !slotted.fits(outer) {
                    return (custom(), Planned::Learning(slotted, learning));
                }
                self.learn(custom(), outer, slotted, learning)
            }
            Planned::Kept(kept) => {
                if !kept.fits(outer) {
                    return (custom(), Planned::Kept(kept));
                }
                // A kept plan that fails to fill holds an operator a kept
                // plan does not, so this run is planned, and each after it.
                match filled_plan_as_is(kept.plan.clone(), outer, budget(&self.db)) {
                    Ok(filled) => (filled, Planned::Kept(kept)),
                    Err(_) => (custom(), Planned::Varies),
                }
            }
        }
    }

    /// Of a subquery not planned with slots, its first learning run, if
    /// `outer` holds no null and its slots are typed. Else it is what the
    /// subquery keeps, planned alone this run. It stays untried while a
    /// value is null. It is planned at each run once a value is of a kind
    /// no slot takes or its plan holds slots of its own, or once it is
    /// decorrelated before learning could pay. A plan with slots that is
    /// one probe of a whole unique key is kept even so, as its probes may
    /// cost less than a build (`probed.rs`).
    fn untried(&self, subquery: &Subquery, outer: &[Value]) -> Result<(Plan, Planned), Planned> {
        if outer.iter().any(Value::is_null) {
            return Err(Planned::Untried);
        }
        let types = outer.iter().map(slot_type).collect::<Option<Vec<DataType>>>().ok_or(Planned::Varies)?;
        if filled(subquery.plan.clone(), &[]).is_err() {
            return Err(Planned::Varies);
        }
        let places = places(&subquery.outer);
        let plan = self.optimized(map_plan_exprs(subquery.plan.clone(), &mut |e| slotted(e, &types, &places)));
        let slotted = Box::new(Slotted { types, plan });
        let with_slots = PhysicalPlanner::slotted(&self.db, outer).plan(&slotted.plan);
        let custom = PhysicalPlanner::new(&self.db).plan(&self.optimized(subquery.bound(outer)));
        if keepable(&with_slots, &self.db) {
            return Ok((custom, KeptRun::of(*slotted, with_slots)));
        }
        if self.decorrelated_soon(subquery) {
            return Ok((custom, Planned::Varies));
        }
        let learning = Learning::default().after(&custom, with_slots);
        Ok((custom, learned(slotted, learning)))
    }

    /// Whether `subquery` is decorrelated after fewer runs than a plan
    /// learns over, so learning its plan would cost more runs than it saves.
    fn decorrelated_soon(&self, subquery: &Subquery) -> bool {
        self.db.settings.count(DECORRELATE_AFTER_RUNS) < usize::from(MOST_LEARNING_RUNS) && subquery.decorrelated().is_some()
    }

    /// A learning run of the plan with slots `slotted`, `custom` the plan
    /// made with its values `outer`, which it runs.
    fn learn(&self, custom: Plan, outer: &[Value], slotted: Box<Slotted>, was: Learning) -> (Plan, Planned) {
        let with_slots = PhysicalPlanner::slotted(&self.db, outer).plan(&slotted.plan);
        let learning = was.after(&custom, with_slots);
        (custom, learned(slotted, learning))
    }
}

/// What a subquery keeps once `learning` says what it learned.
fn learned(slotted: Box<Slotted>, learning: Learning) -> Planned {
    match learning.outcome() {
        Learned::Kept(plan) => KeptRun::of(*slotted, *plan),
        Learned::Learning(learning) => Planned::Learning(slotted, learning),
        Learned::Stopped => Planned::Varies,
    }
}

#[cfg(test)]
mod tests;
