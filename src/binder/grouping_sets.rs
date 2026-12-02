//! [ISO/IEC 9075-2:2023 §7.13, §6.9] The grouping of a grouped query, and
//! the `<grouping operation>`. A primitive `<group by clause>` groups by
//! its grouping columns. Any other groups by each of its grouping sets,
//! ROLLUP, CUBE and GROUPING SETS taken to the sets they stand for
//! (`expansion.rs`), all grouped at once (`layout.rs`). GROUPING is 1 of a
//! column a group's set leaves out, else 0.
//!
//! The Syntax Rules make the query of grouping sets the UNION of one
//! grouped query for each set. Each column a set leaves out is null in it,
//! in set functions' arguments too [SR17 m iii 1 A II], and GROUPING of it
//! is 1. The rows of the FROM/WHERE result are read once here, not once
//! for each set. Each row is made once for each set, so each set's groups
//! are the groups of one grouping, with the same rows. HAVING is applied
//! to each group, as to each set's. ALL keeps two sets alike apart.
//! DISTINCT, whose UNION removes their rows alike, keeps one of them, and
//! removes rows alike of any two others where the grouping could leave
//! them apart.

mod expansion;
mod layout;

use std::cell::RefCell;

use self::expansion::{Expansion, Set};
use super::collation::{any_of, of_column};
use super::query::distinct;
use super::subquery::outer_grouping;
use super::window::{Inner, grouped_windowed};
use super::{Binder, Grouping, OutColumn, Scope, rule};
use crate::ast::{GroupBy, ValueExpression};
use crate::error::{At, Code, Result, SqlError};
use crate::logical::{AggCall, Cond, Distribution, Expr, LogicalPlan, Unnest, map_cond_columns, map_expr_columns};
use crate::storage::Row;
use crate::value::{ArithOp, BIGINT_PRECISION, DataType, Decimal, Spelled, Value};

/// \[DESIGN\] The most column references a GROUPING may have. Its value is
/// at most 2 to their number, less 1 [§6.9 SR10c], and is held in the
/// `BIGINT_PRECISION` digits of its type (`grouping_type`).
pub const MAX_GROUPING_ARGUMENTS: usize = 59;

/// [ISO/IEC 9075-2:2023 §6.9 SR10c] What GROUPING of all but the last of
/// its column references is multiplied by before the last's is added.
const GROUPING_WEIGHT: i128 = 2;

/// [ISO/IEC 9075-2:2023 §6.9 SR10b] The type of GROUPING. It is exact
/// numeric of scale 0, of the implementation-defined precision (IV081)
/// BIGINT has.
fn grouping_type() -> DataType {
    DataType::Exact { precision: BIGINT_PRECISION, scale: 0, spelled: Spelled::Bigint }
}

/// The integer `n` as an exact numeric value of scale 0.
fn integer(n: i128) -> Expr {
    Expr::Const(Value::Exact(Decimal::new(n, 0)))
}

/// [SR17] The grouping sets of a grouped query, laid out (`layout.rs`).
pub(super) struct Sets {
    /// The FROM row's column of each column grouped by, PC [SR17d].
    pcs: Vec<usize>,
    /// Of each, its value of a group, over the grouping's rows.
    values: Vec<Expr>,
    /// Of each, whether a set leaves it out, so its value may be null.
    left_out: Vec<bool>,
    /// The first GROUPING bit among the grouping's columns, one for each
    /// of `pcs`.
    bits: usize,
    /// The arrays the FROM row is made once for each set by, and the names
    /// of their columns.
    collections: Vec<Expr>,
    names: Vec<String>,
    /// The projection after them. It is their columns, then each PC's value
    /// in its set, then a column for each collation of a PC grouped by
    /// under more than one.
    appended: Vec<Expr>,
    /// [GR2a] The groups of the empty grouping sets.
    seeds: Vec<Row>,
    /// The FROM row's column of each PC, and its value's column, which set
    /// functions' arguments read [SR17 m iii 1 A II].
    masked: Vec<(usize, usize)>,
    /// Of GROUP BY DISTINCT, if its rows alike are to be removed, the
    /// result columns of the PCs' values in SL2 [SR17l, SR17n].
    sl2: Option<Vec<OutColumn>>,
}

impl Sets {
    /// The value of a group of the column grouped by `pos` of the FROM row.
    pub(super) fn value_of(&self, pos: usize) -> Option<&Expr> {
        self.pcs.iter().position(|&c| c == pos).and_then(|k| self.values.get(k))
    }

    /// The group column of the GROUPING bit of the column grouped by `pos`.
    fn bit_of(&self, pos: usize) -> Option<usize> {
        self.pcs.iter().position(|&c| c == pos).map(|k| self.bits.saturating_add(k))
    }

    /// Whether a set leaves out the column grouped by `pos`, so its value
    /// may be null.
    pub(super) fn left_out(&self, pos: usize) -> bool {
        self.pcs.iter().position(|&c| c == pos).and_then(|k| self.left_out.get(k)).is_some_and(|&l| l)
    }

    /// [GR2a] Whether a set is empty, so a group of it may have no rows.
    pub(super) fn has_empty(&self) -> bool {
        !self.seeds.is_empty()
    }
}

/// The grouping of a query bound by `binder`, grouped by `group_by` if
/// written, else one group [X3.135-1986 §5.23 GR1, §5.25 GR1].
pub(super) fn grouping(binder: &Binder<'_>, group_by: Option<&GroupBy>) -> Result<Grouping> {
    let expansion = match group_by {
        Some(g) => expansion::expand(g)?,
        None => Expansion::Primitive(Vec::new()),
    };
    match expansion {
        Expansion::Primitive(columns) => primitive(binder, &columns),
        Expansion::Sets(sets) => {
            let distinct = group_by.is_some_and(|g| g.distinct);
            let determinants = sets.iter().map(|s| determinants(binder, s)).collect::<Result<_>>()?;
            let keyed = keyed_of(binder, &sets)?;
            let (columns, collations, sets) = layout::laid_out(binder, &sets, distinct)?;
            let (aggs, collated) = (RefCell::new(Vec::new()), RefCell::new(Vec::new()));
            Ok(Grouping { columns, collations, aggs, collated, sets: Some(sets), determinants, keyed })
        }
    }
}

/// [ISO/IEC 9075-2:2023 §6.7 SR8, §4.26.2] The FROM-row columns of the
/// grouping set `set` on which a column may be functionally dependent.
/// They are those grouped by their own collation. One grouped by a
/// COLLATE may group values told apart by its own, so no dependency on it
/// is known [§4.26.13].
fn determinants(binder: &Binder<'_>, set: &Set<'_>) -> Result<Vec<usize>> {
    set.iter().filter(|g| g.collate.is_none()).map(|g| binder.resolve(&g.column).map(|(pos, _)| pos)).collect()
}

/// [ISO/IEC 9075-2:2023 §9.12] Of the FROM-row columns grouping sets
/// `sets` group by, each of a structured type with its value given its
/// comparison key.
fn keyed_of(binder: &Binder<'_>, sets: &[Set<'_>]) -> Result<Vec<(usize, Expr)>> {
    let mut keyed: Vec<(usize, Expr)> = Vec::new();
    for g in sets.iter().flatten() {
        let (pos, t) = binder.resolve(&g.column)?;
        if matches!(t, DataType::Structured(_)) && !keyed.iter().any(|(p, _)| *p == pos) {
            keyed.push((pos, super::structured::keyed_operand(binder.context(), (Expr::Column(pos), &t), "GROUP BY").or_at(g.column.at)?));
        }
    }
    Ok(keyed)
}

/// [SR10, SR11] The grouping of a primitive `<group by clause>` of
/// `columns`.
fn primitive(binder: &Binder<'_>, columns: &Set<'_>) -> Result<Grouping> {
    let mut at = Vec::new();
    let mut collations = Vec::new();
    let mut keyed = Vec::new();
    for g in columns {
        // [X3.135-1986 §5.22 SR2] Each grouping column references a column
        // of T. [ISO/IEC 9075-2:2023 §9.12 SR2a] It is an operand of a
        // grouping operation.
        let (pos, t) = binder.resolve(&g.column)?;
        super::composite::grouping_operand(binder.db, &t, "GROUP BY").or_at(g.column.at)?;
        if matches!(t, DataType::Structured(_)) {
            let e = super::structured::keyed_operand(binder.context(), (Expr::Column(pos), &t), "GROUP BY").or_at(g.column.at)?;
            keyed.push((pos, e));
        }
        at.push(pos);
        // [ISO/IEC 9075-2:2023 §9.15] It is grouped by its collation.
        collations.push(binder.grouped_by(g)?);
    }
    Ok(Grouping {
        columns: at,
        collations: any_of(collations),
        aggs: RefCell::new(Vec::new()),
        collated: RefCell::new(Vec::new()),
        sets: None,
        determinants: vec![determinants(binder, columns)?],
        keyed,
    })
}

/// [ISO/IEC 9075-2:2023 §7.13 SR17n, §9.12 SR2f] That, of GROUP BY
/// DISTINCT of grouping sets, each result column of `columns` is an
/// operand of the grouping operation its UNION DISTINCT is.
pub(super) fn checked(db: &crate::db::State, g: &Grouping, group_by: Option<&GroupBy>, columns: &[OutColumn]) -> Result<()> {
    if g.sets.is_none() || !group_by.is_some_and(|b| b.distinct) {
        return Ok(());
    }
    columns.iter().try_for_each(|c| super::composite::grouping_operand(db, &c.data_type, "GROUP BY DISTINCT"))
}

/// [X3.135-1986 §5.22, §5.23, §5.25 GR1-GR2] `plan` grouped by `g`, the
/// groups HAVING accepts kept, and the select list `exprs`, of `columns`,
/// applied. Without GROUP BY, or of GROUP BY (), the aggregation gives one
/// group even of no rows. That group is the argument of a non-grouped
/// query's set functions [ISO/IEC 9075:1992 §7.9 GR1a i], the single group
/// HAVING alone makes [ISO/IEC 9075:1992 §7.8 GR1], or T as its only group
/// [ISO/IEC 9075-2:2023 §7.13 GR2a]. A grouped table of 0 groups gives no
/// row, whatever the select list [ISO/IEC 9075:1992 §7.9 GR1b i]. GROUP BY
/// a column of no rows makes none, and HAVING may remove every group, the
/// single one included.
pub(super) fn grouped(
    binder: &Binder<'_>,
    plan: LogicalPlan,
    (g, having): (Grouping, Option<Cond>),
    (exprs, selected, once): (Vec<Expr>, &[OutColumn], bool),
) -> LogicalPlan {
    let Grouping { columns: groups, collations, aggs, collated, sets, keyed, .. } = g;
    // [ISO/IEC 9075-2:2023 §9.12] Columns of a type ordered by MAP are
    // grouped by their keys.
    let plan = if keyed.is_empty() {
        plan
    } else {
        let mut keyed_exprs: Vec<Expr> = (0..plan.width()).map(Expr::Column).collect();
        for (pos, e) in keyed {
            if let Some(slot) = keyed_exprs.get_mut(pos) {
                *slot = e;
            }
        }
        LogicalPlan::Project { exprs: keyed_exprs, input: Box::new(plan) }
    };
    let aggs = aggs.into_inner();
    // [ISO/IEC 9075-2:2023 §9.20] Of a grouped windowed query, its windows
    // are over its groups, which its DISTINCT is of.
    let windows = binder.take_windows().map(|w| {
        let mut compared = if collations.is_empty() { vec![None; groups.len()] } else { collations.clone() };
        compared.extend(aggs.iter().zip(collated.into_inner()).map(|(a, c)| c.filter(|_| a.result.is_character())));
        (w, Inner { once, compared, aggs_from: groups.len(), sl2: None })
    });
    let Some(sets) = sets else {
        let plan = having_of(LogicalPlan::Aggregate { groups, collations, aggs, seeds: Vec::new(), input: Box::new(plan) }, having);
        return match windows {
            Some((w, inner)) => grouped_windowed(w, plan, inner, exprs),
            None => LogicalPlan::Project { exprs, input: Box::new(plan) },
        };
    };
    let Sets { values, bits, collections, names, appended, seeds, masked, sl2, .. } = sets;
    let spread = vec![None; collections.len()];
    let unnest = Unnest { collections, spread, ordinality: false, outer: None, names, input: plan, json: None, graph: None, lateral: None };
    let made = LogicalPlan::Unnest(Box::new(unnest));
    let rows = LogicalPlan::Project { exprs: appended, input: Box::new(made) };
    // [SR17 m iii 1 A II] A set function's argument, and its filter, read
    // each column grouped by as its set has it.
    let value = |c: usize| masked.iter().find(|(pos, _)| *pos == c).map_or(c, |(_, v)| *v);
    let masked_agg = |a: AggCall| AggCall {
        arg: a.arg.map(|e| map_expr_columns(e, &value)),
        filter: a.filter.map(|c| map_cond_columns(c, &value)),
        distribution: a.distribution.map(|d| Box::new(Distribution { fraction: map_expr_columns(d.fraction.clone(), &value), ..*d })),
        ..a
    };
    let aggs = aggs.into_iter().map(masked_agg).collect();
    let groups_kept = having_of(LogicalPlan::Aggregate { groups, collations, aggs, seeds, input: Box::new(rows) }, having);
    match (sl2, windows) {
        (Some(pcs), None) => union_distinct(binder, groups_kept, (pcs, values, bits), (exprs, selected)),
        (None, None) => LogicalPlan::Project { exprs, input: Box::new(groups_kept) },
        (sl2, Some((w, inner))) => {
            let session = binder.session_collation;
            let sl2 = sl2.map(|pcs| (values, pcs.iter().map(|c| of_column(binder.db, session, c)).collect(), bits));
            grouped_windowed(w, groups_kept, Inner { sl2, ..inner }, exprs)
        }
    }
}

/// [SR17l, SR17n] The select list `exprs`, of `selected`, of the groups
/// `groups_kept`, its rows alike removed as UNION DISTINCT removes them of
/// SL2. SL2 is the value of each PC, of the result columns `pcs`, then
/// each PC's GROUPING bit, the first of which is the group column `bits`,
/// then the select list.
fn union_distinct(
    binder: &Binder<'_>,
    groups_kept: LogicalPlan,
    (pcs, values, bits): (Vec<OutColumn>, Vec<Expr>, usize),
    (exprs, selected): (Vec<Expr>, &[OutColumn]),
) -> LogicalPlan {
    let p = pcs.len();
    let bit = OutColumn { name: None, collation: None, data_type: grouping_type(), not_null: true, origin: None };
    let mut columns = pcs;
    columns.extend(std::iter::repeat_n(bit, p));
    columns.extend(selected.iter().cloned());
    let mut list = values;
    list.extend((0..p).map(|k| Expr::Column(bits.saturating_add(k))));
    let start = list.len();
    list.extend(exprs);
    let projected = LogicalPlan::Project { exprs: list, input: Box::new(groups_kept) };
    let once = distinct(projected, (binder.db, binder.session_collation), &columns);
    LogicalPlan::Project { exprs: (start..columns.len()).map(Expr::Column).collect(), input: Box::new(once) }
}

/// `plan`, its groups those `having` accepts, if written.
fn having_of(plan: LogicalPlan, having: Option<Cond>) -> LogicalPlan {
    match having {
        Some(cond) => LogicalPlan::Filter { cond, input: Box::new(plan) },
        None => plan,
    }
}

impl Binder<'_> {
    /// [ISO/IEC 9075-2:2023 §6.9] GROUPING of the column references `args`
    /// where `scope` says. If each is an outer reference, it is of the
    /// enclosing query they reference [SR3, SR6b]. Else it is in a group of
    /// this query [SR7], and each shall be a grouping column of it [SR10a].
    /// Each is 1 if the group's set leaves it out, else 0 [§7.13 SR17 m
    /// iii], and always 0 of a primitive GROUP BY [§7.13 SR11]. The value
    /// is twice that of all but the last, plus the last's [SR10c].
    pub(super) fn grouping_operation(&self, args: &[ValueExpression], scope: Scope<'_>) -> Result<(Expr, DataType)> {
        if args.len() > MAX_GROUPING_ARGUMENTS {
            return Err(SqlError::new(
                Code::Unsupported,
                format!(
                    "[ISO/IEC 9075-2:2023 §6.9 SR10b, SR10c] GROUPING of more than {MAX_GROUPING_ARGUMENTS} column references exceeds the {BIGINT_PRECISION} digits of its implementation-defined precision"
                ),
            ));
        }
        if let Some(outer) = self.outer {
            let outward = args.iter().map(|a| self.is_outer_argument(a)).collect::<Result<Vec<_>>>()?;
            if outward.iter().all(|&o| o) {
                return outer_grouping(outer, args);
            }
        }
        let g = match scope {
            Scope::Groups(g, _) => g,
            Scope::Rows(why) => return Err(rule(why)),
            Scope::Select => return Err(not_grouping("its query has no grouping column")),
        };
        let mut value: Option<Expr> = None;
        for a in args {
            let bit = self.grouping_bit(a, g)?;
            value = Some(match value {
                None => bit,
                Some(v) => {
                    let doubled = Expr::Arith(Box::new(v), ArithOp::Mul, Box::new(integer(GROUPING_WEIGHT)));
                    Expr::Arith(Box::new(doubled), ArithOp::Add, Box::new(bit))
                }
            });
        }
        Ok((value.unwrap_or_else(|| integer(0)), grouping_type()))
    }

    /// [ISO/IEC 9075-2:2023 §6.9 SR10a, §7.13 SR11, SR17 m iii] GROUPING of
    /// the column reference `a` alone, of a group of `g`.
    fn grouping_bit(&self, a: &ValueExpression, g: &Grouping) -> Result<Expr> {
        let ValueExpression::Column(cs) = a else {
            return Err(SqlError::new(Code::Api, "[DESIGN] GROUPING is read with column references"));
        };
        let pos = match self.local(cs)? {
            Some((pos, _, _)) => pos,
            // An outer reference, among references of this query.
            None => match self.outer {
                Some(_) => return Err(not_grouping(&cs.column)).or_at(cs.at),
                None => self.resolve(cs)?.0,
            },
        };
        let not = || not_grouping(&self.names.get(pos).cloned().unwrap_or_default());
        let bit = match &g.sets {
            Some(sets) => sets.bit_of(pos).map(Expr::Column),
            None => g.columns.contains(&pos).then(|| integer(0)),
        };
        bit.ok_or_else(not).or_at(cs.at)
    }
}

/// [ISO/IEC 9075-2:2023 §6.9 SR10a] The error of an argument of GROUPING,
/// `found`, that is no grouping column of its query.
fn not_grouping(found: &str) -> SqlError {
    rule(format!("[ISO/IEC 9075-2:2023 §6.9 SR10a] each argument of GROUPING references a grouping column of its query (found {found})"))
}
