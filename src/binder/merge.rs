//! [ISO/IEC 9075-2:2023 §14.12] A `<merge statement>`, bound. It holds its target
//! table, the rows of its source each joined to the target rows it
//! matches, and its WHEN clauses, each bound over those rows.

use std::collections::BTreeSet;

use crate::ast::{MatchedAction, MergeStatement, MergeWhen};
use crate::catalog::{QualifiedName, TableDesc};
use crate::error::Result;
use crate::exec::TransitionRows;
use crate::logical::{Cond, Expr, LogicalPlan};

use super::{Binder, Context, ObjectColumn, ViewCheck};

mod clauses;
mod rows;
mod source;
mod target;
#[cfg(test)]
mod tests;

/// [ISO/IEC 9075-2:2023 §14.12] A MERGE, bound.
///
/// Each row of `rows` is laid out the same, and every condition and
/// expression of it is bound over that layout:
///
/// - the base table's columns, `desc.columns.len()` of them, of a target
///   row a source row matches, or every one null;
/// - the source's columns, `source_width` of them;
/// - for each WHEN NOT MATCHED clause of a search condition, in order,
///   its flag (`BoundWhen::NotMatched`);
/// - the target row's row id (`storage::located`), null of a source row
///   no target row matches;
/// - of a target with proper subtables (`members`), the table the target
///   row is of, 0 for the table and k for the member k - 1.
///
/// The conditions and expressions read only the first two parts.
#[derive(Debug, Clone)]
pub struct BoundMerge {
    /// The table or view the statement names.
    pub named: QualifiedName,
    /// The base table. It is the target itself, or the base table of the updatable view
    /// [X3.135-1986 §6.5 GR2; ISO/IEC 9075-2:2023 §14.12 SR7].
    pub table: QualifiedName,
    /// Its description.
    pub desc: TableDesc,
    /// The width of the source's rows.
    pub source_width: usize,
    /// \[GR5\] Each source row joined to each target row the ON condition
    /// and the views' conditions match, or alone if none does, laid out as
    /// above. It is the source LEFT JOIN the target, read before any row is
    /// changed.
    pub rows: LogicalPlan,
    /// The ON condition and the views' conditions, over a row's first two
    /// parts. A target row changed since it was read is checked again by
    /// it (RULES.md D29).
    pub on: Cond,
    /// The `<merge when clause>`s, in order.
    pub clauses: Vec<BoundWhen>,
    /// [ISO/IEC 9075:1992 §11.19 GR11; ISO/IEC 9075-2:2023 §14.12 GR7] The
    /// views WITH CHECK OPTION it spans, which every row it updates or
    /// inserts is checked against.
    pub checks: Vec<ViewCheck>,
    /// The authorization identifier it runs under. It is CURRENT_USER.
    pub auth: String,
    /// [ISO/IEC 9075-2:2023 §15.14 GR9] Of each clause, in order, each
    /// generated column of the base table an update by it writes, by its
    /// position, its generation expression bound over its row, as
    /// `written_generations` gives them; none of a clause that updates no
    /// row.
    pub generated: Vec<Vec<(usize, Expr)>>,
    /// [ISO/IEC 9075-2:2023 §14.12 GR6a i 1 A I] Of a typed table named
    /// without ONLY, its proper subtables, whose rows it reads and changes
    /// by their superrows; else none.
    pub members: Vec<QualifiedName>,
}

/// [ISO/IEC 9075-2:2023 §14.12] A `<merge when clause>`, bound.
#[derive(Debug, Clone)]
pub enum BoundWhen {
    /// WHEN MATCHED, with its search condition, if written, and what it does to
    /// its subject rows [GR6a i].
    Matched {
        /// The `<search condition>` after AND, if written.
        condition: Option<Cond>,
        /// Its update or delete.
        action: BoundAction,
    },
    /// WHEN NOT MATCHED [GR6a ii]. It holds the source rows it inserts a row for
    /// and the values of their object columns.
    NotMatched {
        /// Of a clause of a search condition SC, the position in a row of
        /// its flag. It is true of a source row for which no target row makes
        /// `ON OR NOT SC` true [GR6a ii 1 to 3]. Of a clause of none, it is none,
        /// as it applies to the source rows no target row matches.
        flag: Option<usize>,
        /// The object columns, as columns of the base table, in the order
        /// of the `<insert column list>`, written or implicit \[SR18a\].
        object: Vec<usize>,
        /// The value of each object column, in that order, over a row's
        /// source columns [SR9, GR6a ii 4]. NULL is a null constant, DEFAULT
        /// the column's default or its generator's next value, as an
        /// INSERT's VALUES binds them (`Binder::values_row`).
        values: Vec<Expr>,
    },
}

/// [ISO/IEC 9075-2:2023 §14.12] A `<merge update or delete specification>`,
/// bound.
#[derive(Debug, Clone)]
pub enum BoundAction {
    /// UPDATE, with each object column's position in the base table's row and
    /// its new value (`None` is NULL), in the order written [GR6a i 1 B
    /// III].
    Update(Vec<(usize, Option<Expr>)>),
    /// DELETE [GR6a i 7].
    Delete,
}

/// [ISO/IEC 9075-2:2023 §14.12] `stmt`, bound; `inserts` the object
/// columns of each of its WHEN NOT MATCHED clauses, in order, as the
/// INSERT each is binds them (`ObjectColumn`), each a column of the base
/// table.
///
/// The target's exposed name is in scope in the ON condition, each WHEN
/// condition and each SET clause \[SR9\], the source's there and in each
/// merge insert value list too [§7.6 SR20b]. Those are bound over the
/// source's columns alone.
///
/// Of a view whose INSTEAD OF triggers take every WHEN clause, `held` its
/// rows, each followed by its ordinal (`storage::located`). T is the view
/// itself, its rows those, each ordinal its row id [ISO/IEC 9075-2:2023
/// §15.10 GR3a, §15.13 GR3a, §15.16 GR3a]; `inserts` are then columns of
/// the view.
///
/// # Errors
///
/// A rule of §14.12, or of what it reads, is broken (SQLCODE -103 and
/// others), or a privilege it needs is not held (SQLCODE -104).
pub fn bind_merge(
    cx: Context<'_>,
    stmt: &MergeStatement,
    inserts: &[Vec<ObjectColumn>],
    held: Option<&TransitionRows>,
) -> Result<BoundMerge> {
    let target::Target { name, write, item, members } = target::bind_target(cx, stmt, held.is_some())?;
    let tw = write.base.columns.len();
    let src = source::bind_source(cx, &stmt.source, (&item, tw))?;
    let names: Vec<String> = item.row_names().into_iter().chain(src.names.iter().cloned()).collect();
    // The target is item 0, so each source item is one further on.
    let visible =
        (0..write.named.columns.len()).map(|k| (0, k)).chain(src.visible.iter().map(|&(i, k)| (i.saturating_add(1), k))).collect();
    let items = std::iter::once(item).chain(src.items.iter().cloned()).collect();
    let both = Binder::new(cx, None, (items, names.clone(), visible), BTreeSet::new());
    let alone = Binder::new(cx, None, (src.items.clone(), names.clone(), src.visible.clone()), BTreeSet::new());
    // [SR19] SC1, the ON condition. A system-versioned table's historical
    // rows are kept in its history, so every row read is current and the
    // condition SR19a adds holds of it.
    let sc1 = clauses::condition(&both, &stmt.on)?;
    let scopes = clauses::Scopes { both: &both, source: &alone, base: &write.base, flags: tw.saturating_add(src.width) };
    let (bound, flagged) = clauses::bind_clauses(&scopes, &stmt.clauses, inserts)?;
    let member_names: Vec<(QualifiedName, Vec<String>)> = members
        .iter()
        .map(|m| (m.clone(), cx.db.catalog.table(m).map(|d| d.columns.iter().map(|c| c.name.clone()).collect()).unwrap_or_default()))
        .collect();
    let sides = rows::Sides {
        base: &write.base,
        names: &names,
        view: write.cond.as_ref(),
        target_width: tw,
        source_width: src.width,
        held,
        members: &member_names,
    };
    let flags = flagged.into_iter().map(|scj| rows::flag(&sides, &sc1, scj)).collect();
    let rows = rows::joined(&sides, src.plan, flags, &sc1);
    // A target row changed since it was read is matched again by the ON
    // condition and the views' conditions (RULES.md D29).
    let on = match write.cond {
        Some(view) => Cond::And(Box::new(sc1), Box::new(view)),
        None => sc1,
    };
    let updated = |c: &MergeWhen| match c {
        MergeWhen::Matched { action: MatchedAction::Update(set), .. } => super::written_generations(cx.db, &write.base, Some(set)),
        MergeWhen::Matched { action: MatchedAction::Delete, .. } | MergeWhen::NotMatched { .. } => Ok(Vec::new()),
    };
    let generated = stmt.clauses.iter().map(updated).collect::<Result<_>>()?;
    Ok(BoundMerge {
        named: name,
        table: write.base.name.clone(),
        desc: write.base,
        source_width: src.width,
        rows,
        on,
        clauses: bound,
        checks: write.checks,
        auth: cx.auth.to_owned(),
        generated,
        members,
    })
}
