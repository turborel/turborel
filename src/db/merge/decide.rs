//! [ISO/IEC 9075-2:2023 §14.12 GR5, GR6a i 1, GR6a ii 1 to 7] What a
//! MERGE does, decided from its joined rows before any row is changed. For
//! each target row it decides its subject clause, the one source row it
//! matches by that clause, and its candidate new row. For each unmatched
//! source row it decides its WHEN NOT MATCHED clause and candidate row.
//! What is decided is held per clause up to the work area, and the rest is
//! spilled (RULES.md D38).

use std::cmp::Ordering;

use super::super::assignment::Assigned;
use super::super::triggers::Instead;
use super::super::{State, StatementContext, api};
use super::routed::Inserting;
use crate::binder::{BoundAction, BoundMerge, BoundWhen};
use crate::catalog::QualifiedName;
use crate::error::{Code, Result, SqlError};
use crate::exec::{Drawn, HeldRows, Subqueries, eval, eval_cond, execute};
use crate::logical::{Expr, Truth};
use crate::physical::Plan;
use crate::spill::ListSpace;
use crate::storage::{Row, RowId, row_id_of};
use crate::value::Value;

/// [ISO/IEC 9075-2:2023 §14.12 GR6a i 1 B III] The rule an update value's
/// assignment cites.
pub(super) const UPDATE_RULE: &str = "ISO/IEC 9075-2:2023 §14.12 GR6a i 1 B III";

/// A MERGE as it runs. It holds the statement bound, where its WHEN NOT
/// MATCHED clauses insert, in order, and what runs its subqueries. It holds
/// where a joined row holds its target row's row id, the INSTEAD OF
/// trigger that takes each clause, if one does, and whether T is a view
/// read as its rows (`merge/routed.rs`).
pub(super) struct Merge<'a> {
    pub(super) bound: &'a BoundMerge,
    pub(super) targets: &'a [Inserting],
    pub(super) runner: &'a dyn Subqueries,
    pub(super) id_column: usize,
    pub(super) routes: &'a [Option<Instead>],
    pub(super) held: bool,
}

impl Merge<'_> {
    /// The INSTEAD OF trigger that takes clause `clause`, if one does.
    pub(super) fn route(&self, clause: usize) -> Option<&Instead> {
        self.routes.get(clause).and_then(Option::as_ref)
    }

    /// [GR6a i 1 A] The tag of the table the target row of `joined` is of,
    /// held after its row id. It is 0 for T and k for its proper subtable
    /// k - 1. It is 0 of a T with none (`BoundMerge::members`).
    fn tag(&self, joined: &Row) -> Result<usize> {
        if self.bound.members.is_empty() {
            return Ok(0);
        }
        let untagged = || api("[DESIGN] a joined row of a MERGE has no table for its target row");
        let Some(Value::Exact(tag)) = joined.get(self.id_column.saturating_add(1)) else { return Err(untagged()) };
        usize::try_from(tag.units).map_err(|_| untagged())
    }

    /// The table the target row of `joined` is of. It is T, or one of its
    /// proper subtables, whose superrow it is.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the row has no table.
    pub(super) fn member(&self, joined: &Row) -> Result<&QualifiedName> {
        let k = self.tag(joined)?;
        let table = if k == 0 { Some(&self.bound.table) } else { self.bound.members.get(k.saturating_sub(1)) };
        table.ok_or_else(|| api("[DESIGN] a joined row of a MERGE names no table of its target"))
    }

    /// The whole row of its table of the target row `id` of `joined`, read
    /// in `cx`, with its first columns, T's, made `prefix`. Of a row of T it
    /// is `prefix` itself [ISO/IEC 9075-2:2023 §4.17.9].
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the row is not there. The storage's errors.
    pub(super) fn whole(&self, cx: StatementContext<'_>, (joined, id): (&Row, RowId), prefix: Row) -> Result<Row> {
        let table = self.member(joined)?;
        if *table == self.bound.table {
            return Ok(prefix);
        }
        let mut row = cx.st.storage_of(table)?.get(cx.tx.id, id)?.ok_or_else(|| api(format!("[DESIGN] row {id} of {table} vanished")))?;
        for (slot, value) in row.iter_mut().zip(prefix) {
            *slot = value;
        }
        Ok(row)
    }
}

/// What one clause does, decided. It is held up to the work area, and the
/// rest is spilled.
pub(super) enum Planned {
    /// A WHEN MATCHED clause's updates. Each is a subject row's id, its row
    /// joined to its matching row, and its candidate new row.
    Updates(HeldRows<(RowId, Row, Row)>),
    /// A WHEN MATCHED clause's deletes. Each is a subject row's id, and its
    /// row joined to its matching row.
    Deletes(HeldRows<(RowId, Row)>),
    /// A WHEN NOT MATCHED clause's candidate rows, and which of the
    /// MERGE's targets they go to.
    Inserts(usize, HeldRows<Row>),
}

impl Planned {
    /// Nothing yet of each of `clauses`, held in `space`.
    fn each(clauses: &[BoundWhen], space: &ListSpace) -> Vec<Planned> {
        let mut inserts = 0_usize;
        let mut planned = Vec::with_capacity(clauses.len());
        for clause in clauses {
            planned.push(match clause {
                BoundWhen::Matched { action: BoundAction::Update(_), .. } => Planned::Updates(HeldRows::new(space.clone())),
                BoundWhen::Matched { action: BoundAction::Delete, .. } => Planned::Deletes(HeldRows::new(space.clone())),
                BoundWhen::NotMatched { .. } => {
                    let target = inserts;
                    inserts = inserts.saturating_add(1);
                    Planned::Inserts(target, HeldRows::new(space.clone()))
                }
            });
        }
        planned
    }
}

/// What `merge` does to each row, from its joined rows, which `physical`
/// gives sorted by row id, and how many it read.
///
/// # Errors
///
/// A row cannot be read or held. A condition or value fails. A target row
/// has more than one matching row (SQLSTATE 21000).
pub(super) fn planned(
    StatementContext { st, tx }: StatementContext<'_>,
    merge: &Merge<'_>,
    physical: Plan,
) -> Result<(Vec<Planned>, Read)> {
    let mut planned = Planned::each(&merge.bound.clauses, &st.list_space());
    let mut grouping = Grouping::default();
    let mut read = Read::default();
    for row in execute(physical, st, tx.id) {
        let joined = row?;
        read.rows = read.rows.saturating_add(1);
        let id = joined.get(merge.id_column).ok_or_else(|| api("[DESIGN] a joined row of a MERGE has no row id"))?;
        let Some(id) = row_id_of(id)? else {
            unmatched(st, merge, &joined, &mut planned)?;
            continue;
        };
        read.matched = read.matched.saturating_add(1);
        let located = (merge.tag(&joined)?, id);
        let first = first_matched(merge, &joined, grouping.limit(located))?;
        if let Some(subject) = grouping.pair(located, first, joined)? {
            subject_row(StatementContext { st, tx }, merge, subject, &mut planned)?;
        }
    }
    if let Some(subject) = grouping.finish()? {
        subject_row(StatementContext { st, tx }, merge, subject, &mut planned)?;
    }
    Ok((planned, read))
}

/// The joined rows a MERGE read before any change. Each is a target row
/// and a source row ON matches it to, or a source row ON matches to none.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Read {
    /// The joined rows, those of `TR1 RIGHT OUTER JOIN TR2 ON SC`.
    pub(super) rows: usize,
    /// Those of a target row, which are those of `TR1, TR2 WHERE SC`.
    pub(super) matched: usize,
}

impl Read {
    /// [ISO/IEC 9075-2:2023 §23.1 GR2f ii] ROW_COUNT of a MERGE of
    /// `clauses`. It is the rows `SELECT COUNT(*)` counts of the target
    /// joined to the source before the MERGE. Of WHEN MATCHED clauses
    /// alone, these are the pairs ON matches [1]. Of WHEN NOT MATCHED
    /// clauses alone, they are the source rows it matches to none [2]. Of
    /// both, they are every joined row [3].
    pub(super) fn row_count(self, clauses: &[BoundWhen]) -> usize {
        let matched = clauses.iter().any(|c| matches!(c, BoundWhen::Matched { .. }));
        let not_matched = clauses.iter().any(|c| matches!(c, BoundWhen::NotMatched { .. }));
        match (matched, not_matched) {
            (true, false) => self.matched,
            (false, true) => self.rows.saturating_sub(self.matched),
            // At least one clause is written [§14.12 Format], so no MERGE is
            // of neither.
            (true, true) | (false, false) => self.rows,
        }
    }
}

/// [GR6a i 1 A] The first WHEN MATCHED clause whose search condition, if
/// any, is true of `joined`, a target row joined to a source row ON
/// matches it to. No clause past `limit` is tried, if it is given.
fn first_matched(merge: &Merge<'_>, joined: &Row, limit: Option<usize>) -> Result<Option<usize>> {
    for (j, clause) in merge.bound.clauses.iter().enumerate() {
        if limit.is_some_and(|l| j > l) {
            break;
        }
        let holds = match clause {
            BoundWhen::Matched { condition: None, .. } => true,
            BoundWhen::Matched { condition: Some(c), .. } => eval_cond(c, joined, merge.runner)? == Truth::True,
            BoundWhen::NotMatched { .. } => false,
        };
        if holds {
            return Ok(Some(j));
        }
    }
    Ok(None)
}

/// [GR6a i 1 B III, GR6a i 7] Plans what the subject row `subject` is for.
/// That is its candidate new row, computed now, before any row is changed,
/// or its deletion. The candidate of a row of a proper subtable of T is the
/// whole row, read in `cx`.
fn subject_row(cx: StatementContext<'_>, merge: &Merge<'_>, subject: Subject, planned: &mut [Planned]) -> Result<()> {
    let Subject { clause, id, joined } = subject;
    let bound = merge.bound;
    let unplanned = || api(format!("[DESIGN] clause {clause} of the MERGE is no WHEN MATCHED clause of its plan"));
    match planned.get_mut(clause).ok_or_else(unplanned)? {
        Planned::Updates(rows) => {
            let Some(BoundWhen::Matched { action: BoundAction::Update(set), .. }) = bound.clauses.get(clause) else {
                return Err(unplanned());
            };
            let old = target_part(merge, &joined)?;
            // [ISO/IEC 9075-2:2023 §15.16 GR3a] A clause a trigger takes
            // writes no base table, so it gives no generated column.
            let generated: &[(usize, Expr)] =
                if merge.route(clause).is_some() { &[] } else { bound.generated.get(clause).map_or(&[], Vec::as_slice) };
            let assigned = Assigned { desc: &bound.desc, set, generated };
            let new = assigned.candidate((&old, &joined), (UPDATE_RULE, merge.runner))?;
            let new = merge.whole(cx, (&joined, id), new)?;
            rows.push((id, joined, new))
        }
        Planned::Deletes(rows) => rows.push((id, joined)),
        Planned::Inserts(..) => Err(unplanned()),
    }
}

/// The target row of `joined`, which is its first columns, those of T.
pub(super) fn target_part(merge: &Merge<'_>, joined: &Row) -> Result<Row> {
    let n = merge.bound.desc.columns.len();
    joined.get(..n).map(<[Value]>::to_vec).ok_or_else(|| api("[DESIGN] a joined row of a MERGE is shorter than its target's"))
}

/// [GR6a ii 4 to 7] The candidate row of `joined`, a source row no target
/// row matches, for the first WHEN NOT MATCHED clause that applies to it,
/// if one does.
fn unmatched(st: &State, merge: &Merge<'_>, joined: &Row, planned: &mut [Planned]) -> Result<()> {
    let Some(clause) = inserting(&merge.bound.clauses, joined) else { return Ok(()) };
    let (Some(BoundWhen::NotMatched { values, .. }), Some(Planned::Inserts(target, rows))) =
        (merge.bound.clauses.get(clause), planned.get_mut(clause))
    else {
        return Err(api(format!("[DESIGN] clause {clause} of the MERGE is no WHEN NOT MATCHED clause of its plan")));
    };
    let target = merge.targets.get(*target).ok_or_else(|| api("[DESIGN] a WHEN NOT MATCHED clause of a MERGE has no target"))?;
    // Bound in the order of the target's object columns [SR18a], one value each.
    if values.len() != target.width() {
        return Err(api("[DESIGN] a WHEN NOT MATCHED clause of a MERGE gives other values than its object columns"));
    }
    // [ISO/IEC 9075-2:2023 §4.29.1] The row's draws of one generator are one.
    let subqueries = &Drawn::new(merge.runner);
    let given = values.iter().map(|e: &Expr| eval(e, joined, subqueries)).collect::<Result<Row>>()?;
    rows.push(target.candidate(st, given, subqueries)?)
}

/// [GR6a ii 5] The first of `clauses` that is a WHEN NOT MATCHED clause
/// applying to `joined`, a source row no target row matches. It is one of
/// no search condition, or one whose flag in `joined` is true [GR6a ii 1
/// to 3].
pub(super) fn inserting(clauses: &[BoundWhen], joined: &Row) -> Option<usize> {
    clauses.iter().position(|clause| match clause {
        BoundWhen::NotMatched { flag: None, .. } => true,
        BoundWhen::NotMatched { flag: Some(i), .. } => matches!(joined.get(*i), Some(Value::Bool(true))),
        BoundWhen::Matched { .. } => false,
    })
}

/// A subject row decided. It holds its clause, its row id, and its row
/// joined to its matching row.
#[derive(Debug)]
pub(super) struct Subject {
    pub(super) clause: usize,
    pub(super) id: RowId,
    pub(super) joined: Row,
}

/// [GR6a i 1] The pairs of one target row after another, each target
/// row's pairs together. It keeps the clause the pairs of the target row
/// being read choose so far.
#[derive(Default)]
pub(super) struct Grouping {
    group: Option<Group>,
}

/// A target row, as the tag of its table (`Merge::member`) and its id.
pub(super) type Located = (usize, RowId);

/// One target row's pairs so far. It keeps the first clause any is true
/// of, the first pair it is true of, and how many it is true of, counted
/// to 2.
struct Group {
    id: Located,
    chosen: Option<(usize, Row)>,
    matching: usize,
}

impl Grouping {
    /// The last clause a pair of target row `id` need be tried against. It
    /// is the clause its pairs so far chose, because no later one can be
    /// its subject clause. It is none of a row none is chosen for yet.
    pub(super) fn limit(&self, id: Located) -> Option<usize> {
        self.group.as_ref().filter(|g| g.id == id).and_then(|g| g.chosen.as_ref().map(|(c, _)| *c))
    }

    /// Takes a pair of target row `id`, `joined`, the first clause true of
    /// it `first`. It gives the subject row of the target row before, if
    /// this pair ends its pairs and it is one.
    ///
    /// # Errors
    ///
    /// As `finish`.
    pub(super) fn pair(&mut self, id: Located, first: Option<usize>, joined: Row) -> Result<Option<Subject>> {
        let ended = match self.group.take() {
            Some(g) => {
                if g.id == id {
                    self.group = Some(g.with(first, joined));
                    return Ok(None);
                }
                g.subject()?
            }
            None => None,
        };
        self.group = Some(Group { id, chosen: None, matching: 0 }.with(first, joined));
        Ok(ended)
    }

    /// The subject row of the last target row, if it is one.
    ///
    /// # Errors
    ///
    /// [GR6a i 1 B II] SQLSTATE 21000 if its subject clause is true of
    /// more than one of its pairs.
    pub(super) fn finish(&mut self) -> Result<Option<Subject>> {
        self.group.take().map_or(Ok(None), Group::subject)
    }
}

impl Group {
    /// It, with a pair `joined` whose first clause true is `first`.
    fn with(self, first: Option<usize>, joined: Row) -> Group {
        let Some(f) = first else { return self };
        let order = self.chosen.as_ref().map_or(Ordering::Less, |(c, _)| f.cmp(c));
        match order {
            Ordering::Less => Group { chosen: Some((f, joined)), matching: 1, ..self },
            // Counted to 2, because more than one is all the rule asks.
            Ordering::Equal => Group { matching: self.matching.saturating_add(1).min(MORE_THAN_ONE), ..self },
            Ordering::Greater => self,
        }
    }

    /// Its subject row, if a clause is true of a pair.
    fn subject(self) -> Result<Option<Subject>> {
        if self.matching > 1 {
            let clause = self.chosen.as_ref().map_or(0, |(c, _)| c.saturating_add(1));
            return Err(SqlError::new(
                Code::Cardinality,
                format!(
                    "[ISO/IEC 9075-2:2023 §14.12 GR6a i 1 B II] a target row is matched by more than one source row its WHEN clause {clause} applies to"
                ),
            ));
        }
        Ok(self.chosen.map(|(clause, joined)| Subject { clause, id: self.id.1, joined }))
    }
}

/// [GR6a i 1 B II] A count of matching rows past which more do not matter.
const MORE_THAN_ONE: usize = 2;
