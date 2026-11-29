//! \[EXTENSION\] Constraints checked at the end of each statement [ISO/IEC
//! 9075:1992 §10.6 GR3]. `Effects` holds what a statement did to rows. Its
//! referential actions run first [§11.8 GR5, GR6] (`integrity/actions.rs`),
//! and they may do more. Then each constraint those rows may have broken
//! is checked (`Check`). These are NOT NULL, CHECK [§11.6 GR3], each
//! FOREIGN KEY of the rows [§11.8 GR2], UNIQUE and PRIMARY KEY [§11.7 GR2],
//! and the foreign keys to the rows deleted or re-keyed [NO ACTION]. Each
//! CHECK with a subquery that reads a table written is checked over all of
//! its own table [§11.6 GR3], and so is each assertion that reads one
//! [§11.34 GR2] (`db/assertions.rs`).
//!
//! A constraint whose mode in the transaction is immediate is checked then.
//! A violation fails the statement, which is undone [X3.135-1986 §7.3
//! GR3b], with SQLCODE -201 and SQLSTATE 23000 [§10.6 GR4]. A deferred
//! one's checks wait in the session (`Deferral`). They are made when SET
//! CONSTRAINTS makes it immediate [§14.2], or at COMMIT, which a violation
//! rolls back [§14.3 GR4, GR5a] (`db/deferral.rs`).
//!
//! Every table read is read under the transaction's locks, or checked at
//! commit by its engine, at every isolation level, so the checks are
//! serializable with what others write [§4.28] (RULES.md D29).
//!
//! Three things are held as lists that spill past MEMORY.WORK_BYTES
//! (`integrity/held.rs`, RULES.md D38). They are what a statement did, with
//! each row's id and an UPDATE's or DELETE's old values, the checks
//! gathered of it, and the checks of deferred constraints waiting. They are
//! read back in order, and the rows of each UNIQUE constraint are checked
//! as they come (`integrity/keys.rs`). What the referential actions keep
//! is bounded alike (`integrity/actions.rs`).

mod actions;
mod before;
mod changes;
mod connections;
mod gather;
mod held;
mod inherited;
mod inserted;
pub(in crate::db) use inserted::RowsChecked;
mod keys;
mod modes;
mod references;
mod rewritten;
mod straight;
mod temporal;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use self::keys::KeyCheck;
pub(super) use self::modes::{Deferral, Whole};
pub(super) use self::straight::Straight;
use super::assertions::Asserted;
use super::{State, plan};
use crate::catalog::{Authorization, ConstraintDesc, ConstraintKind, Horizon, QualifiedName, TableDesc};
use crate::error::{Code, Result, SqlError, Subject, fail};
use crate::exec::{Heard, HeldRows, eval_cond, execute};
use crate::logical::{Cond, LogicalPlan, Truth};
use crate::spill::ListSpace;
use crate::storage::{Row, RowId};
use crate::txn::Txn;
use crate::value::Value;

/// One thing a statement did to a row.
#[derive(Clone)]
enum Effect {
    Inserted {
        table: QualifiedName,
        id: RowId,
    },
    /// Updated, from `old`, the values of `columns` given.
    Updated {
        table: QualifiedName,
        id: RowId,
        old: Row,
        columns: Vec<usize>,
    },
    Deleted {
        table: QualifiedName,
        id: RowId,
        old: Row,
    },
}

/// What a statement did to rows, in order, for the constraints checked at
/// its end. It is held as a list that spills (`integrity/held.rs`), with
/// the space where its lists spill. It keeps the authorization identifier
/// the statement runs under, which is CURRENT_USER to a default its
/// referential actions give [§11.5 GR1c]. It keeps the session's
/// constraint modes, where the checks of deferred constraints wait. It
/// keeps the rows the session changed through cursors still open, and
/// where to note a referential action on one [§11.8 GR8].
pub(super) struct Effects<'a> {
    done: HeldRows<Effect>,
    space: ListSpace,
    user: Authorization,
    /// The statement's instant and its session's time zone, for the
    /// defaults its referential actions give.
    pub(super) now: crate::value::datetime::Now,
    deferral: &'a RefCell<Deferral>,
    pub(super) cursors: Cursored<'a>,
    /// The tables whose rows it wrote again whole, or took away at once
    /// (`integrity/rewritten.rs`).
    rewritten: Vec<QualifiedName>,
    /// [ISO/IEC 9075-2:2023 §4.46.2] The state changes of a session's
    /// statement in a catalog with triggers, and the session that executes
    /// the triggers they activate (`db/triggers/fire.rs`).
    pub(super) triggered: Option<super::triggers::Triggered<'a>>,
    /// The session of a session's statement. It runs a function that
    /// possibly modifies SQL-data that the statement's values invoke
    /// (`routines::Hosted`).
    pub(super) host: Option<&'a super::Session>,
    /// [ISO/IEC 9075-2:2023 §7.6 GR5] Where a delta table's statement records
    /// its rows (`db/delta.rs`).
    pub(super) delta: Option<super::delta::Collector>,
    /// [ISO/IEC 9075-2:2023 §7.6 GR5a] The tables of a FINAL TABLE being
    /// read, which none may change, and the SQLSTATE that refuses a change.
    pub(super) restricted: Option<(Vec<QualifiedName>, crate::error::SqlState)>,
    /// \[EXTENSION\] The rows the statement moved to another partition, as
    /// they are there (RULES.md D155). It does not change them again.
    moved_in: HashSet<(QualifiedName, RowId)>,
}

/// [ISO/IEC 9075:1992 §11.8 GR8] The rows a session changed through each
/// cursor still open, by positioned UPDATE or DELETE, each as the cursor's
/// name, table and row. It notes the cursor whose row a referential action
/// changed, once one did.
pub(super) struct Cursored<'a> {
    pub(super) rows: Vec<(String, QualifiedName, RowId)>,
    pub(super) conflict: &'a RefCell<Option<String>>,
}

impl Cursored<'_> {
    /// A referential action changes row `id` of `table`. If a cursor
    /// changed it, this notes a cursor operation conflict.
    pub(super) fn acted_on(&self, table: &QualifiedName, id: RowId) {
        if let Some((cursor, ..)) = self.rows.iter().find(|(_, t, r)| t == table && *r == id) {
            self.conflict.borrow_mut().get_or_insert_with(|| cursor.clone());
        }
    }
}

impl<'a> Effects<'a> {
    /// Nothing yet done by a statement of `user`. Its session's constraint
    /// modes are `deferral`'s and its cursors are `cursors`. What it does is
    /// held in `space`.
    pub(super) fn new(user: Authorization, deferral: &'a RefCell<Deferral>, cursors: Cursored<'a>, space: ListSpace) -> Effects<'a> {
        let now = crate::value::datetime::Now::default();
        let (done, rewritten) = (HeldRows::new(space.clone()), Vec::new());
        Effects {
            done,
            space,
            user,
            now,
            deferral,
            cursors,
            rewritten,
            triggered: None,
            host: None,
            delta: None,
            restricted: None,
            moved_in: HashSet::new(),
        }
    }

    /// Whose the statement is. This is the top cell of its authorization
    /// stack and its SQL-session user identifier.
    pub(super) fn user(&self) -> &Authorization {
        &self.user
    }

    /// Calls `each` with the rows of `of` the statement changed, each
    /// once, in the order first changed, with what each was before it. A
    /// row it inserted was nothing before. What it did is read back as it
    /// is held, spilled or not, and only the ids seen are kept.
    ///
    /// # Errors
    ///
    /// The spill area's, reading back what it did, or `each`'s.
    pub(super) fn visit_changed(&mut self, of: &QualifiedName, each: &mut dyn FnMut(RowId, Option<&Row>) -> Result<()>) -> Result<()> {
        let mut seen = HashSet::new();
        self.done.visit(&mut |effect| {
            let (table, id, before) = match effect {
                Effect::Inserted { table, id } => (table, *id, None),
                Effect::Updated { table, id, old, .. } | Effect::Deleted { table, id, old } => (table, *id, Some(old)),
            };
            if table == of && seen.insert(id) {
                return each(id, before);
            }
            Ok(())
        })
    }
}

/// One constraint to check of what a statement did. It is checked at the
/// statement's end if the constraint is immediate, else when it becomes so.
#[derive(Clone)]
pub(super) enum Check {
    /// NOT NULL, a CHECK without a subquery, or a FOREIGN KEY, of row `id`
    /// of `table`.
    Row { table: QualifiedName, constraint: QualifiedName, id: RowId },
    /// UNIQUE or PRIMARY KEY, of row `id` of `table`. The rows of one
    /// constraint come one after another and are checked together
    /// (`KeyCheck`).
    Unique { table: QualifiedName, constraint: QualifiedName, id: RowId },
    /// A CHECK with a subquery, over all of `table`.
    Table { table: QualifiedName, constraint: QualifiedName },
    /// FOREIGN KEY `constraint` of `child`, once `old`, a row it references,
    /// was deleted, or row `id` updated from it [NO ACTION].
    Referenced { child: QualifiedName, constraint: QualifiedName, old: Row, id: Option<RowId> },
    /// An assertion, once a table it reads is written [ISO/IEC 9075:1992 §11.34].
    Assertion { constraint: QualifiedName },
    /// A deferred assertion that no row passes, of row `id` of `table`
    /// written, and the row before it, if kept (`db/assertions/changes.rs`).
    AssertedRow { table: QualifiedName, constraint: QualifiedName, id: RowId, before: Option<Row> },
}

impl Check {
    /// The name of the constraint it checks.
    pub(super) fn constraint(&self) -> &QualifiedName {
        match self {
            Check::Row { constraint, .. }
            | Check::Unique { constraint, .. }
            | Check::Table { constraint, .. }
            | Check::Referenced { constraint, .. }
            | Check::Assertion { constraint }
            | Check::AssertedRow { constraint, .. } => constraint,
        }
    }

    /// The table of the constraint it checks. An assertion has none.
    pub(super) fn table(&self) -> Option<&QualifiedName> {
        match self {
            Check::Row { table, .. } | Check::Unique { table, .. } | Check::Table { table, .. } => Some(table),
            Check::Referenced { child, .. } => Some(child),
            Check::Assertion { .. } | Check::AssertedRow { .. } => None,
        }
    }

    /// Which check it is, if it is of a constraint over all it reads and
    /// not of a row. It is the same whichever statement asked for it. One
    /// made when the constraint is checked [ISO/IEC 9075:1992 §4.10.1] does
    /// the work of all.
    pub(super) fn whole(&self) -> Option<Whole> {
        match self {
            Check::Table { table, constraint } => Some((Some(table.clone()), constraint.clone())),
            Check::Assertion { constraint } => Some((None, constraint.clone())),
            Check::Row { .. } | Check::Unique { .. } | Check::Referenced { .. } | Check::AssertedRow { .. } => None,
        }
    }
}

/// A constraint's failure `e`, about constraint `c` of `desc` if about
/// nothing [ISO/IEC 9075:1992 §18.1 GR3f].
fn broken(e: SqlError, (desc, c): (&TableDesc, &ConstraintDesc)) -> SqlError {
    if e.code == Code::Constraint && e.about_nothing() { e.about(Subject::constraint(c.name.parts(), desc.name.parts())) } else { e }
}

/// What a statement's end checks at once with. These are its transaction,
/// and what its checks keep.
type Now<'t, 'c> = (&'t Txn, &'t mut Checking<'c>);

/// The row a row check read last, of its table and id, if it is there.
type ReadRow = Option<(QualifiedName, RowId, Option<Row>)>;

/// What the checks of a statement, or those made at once, keep as they
/// are made (RULES.md D415). Each CHECK condition is bound once. The rows
/// of one UNIQUE constraint, given one after another, share one check. It
/// keeps how each deferred assertion's rows are checked, and the row the
/// last row check read, because the checks of one row come one after
/// another.
#[derive(Default)]
pub(super) struct Checking<'s> {
    bound: HashMap<QualifiedName, Cond>,
    read: ReadRow,
    key: Option<KeyCheck<'s>>,
    asserted: HashMap<QualifiedName, Asserted>,
}

impl Checking<'_> {
    /// The end of the rows of the UNIQUE constraint being checked, if any.
    ///
    /// # Errors
    ///
    /// Its failure held back (`KeyCheck::finish`).
    pub(super) fn finish(&mut self) -> Result<()> {
        self.key.take().map_or(Ok(()), KeyCheck::finish)
    }
}

impl State {
    /// Ends the checks `checking` made in transaction `tx`. The UNIQUE
    /// constraint being checked is ended, and the deferred assertions of the
    /// rows written are checked of them all together.
    ///
    /// # Errors
    ///
    /// As `Checking::finish` and `State::end_asserted`.
    pub(super) fn end_checking(self: &Arc<Self>, tx: &Txn, checking: &mut Checking<'_>) -> Result<()> {
        checking.finish()?;
        self.end_asserted(tx, &mut checking.asserted)
    }
}

/// The name SET CONSTRAINTS gives constraint `c` by. A domain's constraint
/// on a column goes by the domain constraint's name [§11.21 GR5].
pub(super) fn mode_name(c: &ConstraintDesc) -> &QualifiedName {
    c.domain.as_ref().unwrap_or(&c.name)
}

impl State {
    /// `table`, and every table a referential action of a change to it may
    /// write, through others too. A statement writing `table` settles the
    /// cursors of these first (`Session::settle_cursors`).
    pub(super) fn written_by(&self, table: &QualifiedName) -> Vec<QualifiedName> {
        // No referential action where no table has a foreign key (RULES.md D415).
        if !self.catalog.constrained().foreign_keys {
            return vec![table.clone()];
        }
        let mut tables: Vec<QualifiedName> = Vec::new();
        let mut next = vec![table.clone()];
        while let Some(t) = next.pop() {
            if tables.contains(&t) {
                continue;
            }
            for child in self.catalog.tables() {
                let acts = self
                    .foreign_keys_of(&child.name)
                    .into_iter()
                    .any(|(_, fk)| self.reaches(&t, &fk.table) && (fk.on_delete.writes() || fk.on_update.writes()));
                if acts {
                    next.push(child.name.clone());
                }
            }
            tables.push(t);
        }
        tables
    }

    /// [ISO/IEC 9075:1992 §10.6 GR3] The end of a statement of transaction
    /// `tx` that did `effects`. Its referential actions run. Then the checks
    /// of its immediate constraints are made, and those of its deferred ones
    /// are left to wait.
    ///
    /// # Errors
    ///
    /// SQLCODE -201 for a constraint violated, with SQLSTATE 23000 [§10.6
    /// GR4], or 27000 for a triggered data change violation [§11.8 GR7].
    /// The reads' and writes' errors.
    pub(super) fn end_statement(self: &Arc<Self>, tx: &Txn, effects: Effects<'_>) -> Result<()> {
        // [ISO/IEC 9075:1992 §4.28] The checks are serializable at every level.
        tx.check_reads(true)?;
        let checked = self.checked(tx, effects);
        let read = tx.check_reads(false);
        let triggered = checked.and_then(|t| read.map(|()| t))?;
        // [ISO/IEC 9075-2:2023 §9.17 GR17b] Then its AFTER triggers run.
        triggered.map_or(Ok(()), |t| t.after(self, tx))
    }

    /// `end_statement`'s work, once its reads are checked. It gives what the
    /// triggers are to read, of a statement whose state changes may
    /// activate some.
    fn checked<'a>(self: &Arc<Self>, tx: &Txn, mut effects: Effects<'a>) -> Result<Option<super::triggers::Triggered<'a>>> {
        // [ISO/IEC 9075-2:2023 §7.6 GR5a, §15.18 GR15] Once its own changes
        // are made, no referential action of FINAL's changes the table.
        if let Some(c) = effects.delta.take() {
            effects.restricted = c.restricted().map(|t| (t, crate::error::SqlState::MODIFY_DELTA_TABLE));
        }
        self.referential_actions(tx, &mut effects)?;
        let triggered = effects.triggered.take();
        let whole = effects.whole_assertions(self)?;
        let mut checking = Checking::default();
        let checks = self.checks(&mut effects, (tx, &mut checking))?;
        let (mut deferred, mut wholes) = (HeldRows::new(effects.space.clone()), Vec::new());
        let modes = effects.deferral;
        {
            let deferral = modes.borrow();
            for check in checks {
                let check = check?;
                let Some(c) = self.constraint_of(&check) else { continue };
                let deferred_now = deferral.deferred(c);
                if deferred_now && deferral.waits(&check) {
                    // A check over all it reads is waiting already. Once
                    // does for every statement that asks for it.
                    continue;
                }
                // A deferred assertion that no row passes waits as the rows
                // it may break.
                let by_rows = if let (Check::Assertion { constraint }, true) = (&check, deferred_now) {
                    !whole.contains(constraint) && self.defer_asserted_rows(constraint, &mut effects, &mut deferred)?
                } else {
                    false
                };
                if by_rows {
                    continue;
                }
                if deferred_now {
                    wholes.extend(check.whole());
                    deferred.push(check)?;
                } else if let Check::Assertion { constraint } = &check {
                    // Immediate, so it held as the statement began.
                    let checked = self.assertion_after(tx, (constraint, whole.contains(constraint)), &mut effects);
                    checked.map_err(|e| self.of_modified(e, constraint, &mut effects))?;
                } else {
                    self.check(tx, &check, &mut checking)?;
                }
            }
            self.end_checking(tx, &mut checking)?;
        }
        effects.deferral.borrow_mut().defer(deferred, wholes);
        Ok(triggered)
    }

    /// The constraint `check` checks, if its table still has it. It is the
    /// table's own, or one of a proper supertable [ISO/IEC 9075-2:2023
    /// §4.25.1].
    pub(super) fn constraint_of(&self, check: &Check) -> Option<&ConstraintDesc> {
        let name = check.constraint();
        let Some(table) = check.table() else { return self.catalog.assertion(name) };
        self.constraints_of(table).into_iter().find(|c| c.name == *name)
    }

    /// Makes `check`, in transaction `tx`, with what `checking` keeps. Each
    /// CHECK condition is bound once. The rows of a UNIQUE constraint are
    /// checked together, once those of the one before are ended.
    ///
    /// # Errors
    ///
    /// SQLCODE -201, SQLSTATE 23000, if the constraint is not satisfied,
    /// about the constraint and its table [ISO/IEC 9075:1992 §18.1 GR3f].
    pub(super) fn check<'s>(self: &'s Arc<Self>, tx: &'s Txn, check: &Check, checking: &mut Checking<'s>) -> Result<()> {
        if !matches!(check, Check::Unique { .. }) {
            checking.finish()?;
        }
        if let Check::AssertedRow { table, constraint, id, before } = check {
            return self.check_asserted_row(tx, (table, constraint, *id, before.as_ref()), &mut checking.asserted);
        }
        let Some(table) = check.table() else { return self.check_assertion_whole(tx, check.constraint()) };
        let (Some(c), Some(desc)) = (self.constraint_of(check), self.catalog.table(table)) else { return Ok(()) };
        self.check_one(tx, check, (desc, c), checking).map_err(|e| broken(e, (desc, c)))
    }

    /// Checks that row `id` of `desc` satisfies its constraint `c` as the
    /// statement's end gathers its checks (RULES.md D421). It checks as
    /// `check` makes a `Check::Row`.
    ///
    /// # Errors
    ///
    /// As `check`.
    fn row_now(&self, tx: &Txn, (desc, c): (&TableDesc, &ConstraintDesc), id: RowId, checking: &mut Checking<'_>) -> Result<()> {
        let at = (&mut checking.bound, &mut checking.read);
        self.check_row(tx, (desc, c), id, at).map_err(|e| broken(e, (desc, c)))
    }

    /// `check`'s work, of constraint `c` of `desc`.
    fn check_one<'s>(
        self: &'s Arc<Self>,
        tx: &'s Txn,
        check: &Check,
        (desc, c): (&'s TableDesc, &'s ConstraintDesc),
        checking: &mut Checking<'s>,
    ) -> Result<()> {
        match check {
            Check::Row { id, .. } => self.check_row(tx, (desc, c), *id, (&mut checking.bound, &mut checking.read)),
            Check::Unique { id, .. } => {
                if checking.key.as_ref().is_some_and(|key| !key.checks(&c.name)) {
                    checking.finish()?;
                }
                if checking.key.is_none() {
                    checking.key = KeyCheck::new((self, tx), desc, (&c.name, &c.kind))?;
                }
                checking.key.as_mut().map_or(Ok(()), |key| key.row(*id))
            }
            Check::Table { .. } => self.check_table(tx, (desc, c), &mut checking.bound),
            Check::Referenced { old, id, .. } => {
                let ConstraintKind::ForeignKey(fk) = &c.kind else { return Ok(()) };
                self.check_referenced(tx, (desc, &c.name, fk), old, *id)
            }
            Check::Assertion { constraint } => self.check_assertion_whole(tx, constraint),
            Check::AssertedRow { table, constraint, id, before } => {
                self.check_asserted_row(tx, (table, constraint, *id, before.as_ref()), &mut checking.asserted)
            }
        }
    }

    /// [ISO/IEC 9075:1992 §18.1 GR3f ii 2] `e`, about assertion `name`. It
    /// is about the table too if the statement modified one table it reads.
    fn of_modified(&self, e: SqlError, name: &QualifiedName, effects: &mut Effects<'_>) -> SqlError {
        let Some(ConstraintKind::Check { reads, .. }) = self.catalog.assertion(name).map(|a| &a.kind) else { return e };
        let mut modified = HashSet::new();
        let seen = effects.done.visit(&mut |effect| {
            let (Effect::Inserted { table, .. } | Effect::Updated { table, .. } | Effect::Deleted { table, .. }) = effect;
            if reads.contains(table) {
                modified.insert(table.clone());
            }
            Ok(())
        });
        let mut tables = modified.into_iter();
        match (seen, tables.next(), tables.next()) {
            (Ok(()), Some(table), None) => e.about(Subject { table: Some(table.parts()), ..Subject::assertion(name.parts()) }),
            _ => e,
        }
    }

    /// Checks that row `id` of `desc`, as it is now, satisfies its
    /// constraint `c`. That is NOT NULL, a CHECK without a subquery [§11.6
    /// GR3], or a FOREIGN KEY [§11.8 GR2].
    fn check_row(
        &self,
        tx: &Txn,
        (desc, c): (&TableDesc, &ConstraintDesc),
        id: RowId,
        (bound, read): (&mut HashMap<QualifiedName, Cond>, &mut ReadRow),
    ) -> Result<()> {
        let table = &desc.name;
        if read.as_ref().is_none_or(|(t, at, _)| t != table || *at != id) {
            *read = Some((table.clone(), id, self.storage_of(table)?.get(tx.id, id)?));
        }
        let Some((_, _, Some(row))) = read.as_ref() else { return Ok(()) };
        self.check_row_values(tx, (desc, c), row, bound)
    }

    /// Checks that `row`, a row of `desc` as it is now, satisfies its
    /// constraint `c`, as `check_row` says.
    fn check_row_values(
        &self,
        tx: &Txn,
        (desc, c): (&TableDesc, &ConstraintDesc),
        row: &Row,
        bound: &mut HashMap<QualifiedName, Cond>,
    ) -> Result<()> {
        let table = &desc.name;
        match &c.kind {
            ConstraintKind::NotNull(at) => {
                if row.get(*at).is_some_and(Value::is_null) {
                    let column = desc.columns.get(*at).map_or("?", |col| col.name.as_str());
                    return fail(Code::Constraint, format!("[X3.135-1986 §6.3 SR3, GR1] column {column} of {table} is NOT NULL"));
                }
            }
            ConstraintKind::Check { text, names, horizon, .. } => {
                let cond = self.bound(table, (c, (text, names, horizon)), bound)?;
                if eval_cond(&cond, row, &Heard(tx.stop.warnings()))? == Truth::False {
                    return fail(Code::Constraint, format!("[ISO/IEC 9075:1992 §11.6 GR3] CHECK {} of {table} is false for a row", c.name));
                }
            }
            ConstraintKind::ForeignKey(fk) => {
                if !self.matches_row(tx, (desc, fk), row)? {
                    return fail(
                        Code::Constraint,
                        format!("[ISO/IEC 9075:1992 §11.8 GR2] a row of {table} references no row of {}: FOREIGN KEY {}", fk.table, c.name),
                    );
                }
            }
            ConstraintKind::Connection(k) => self.check_connection(tx, desc, (&c.name, k), row)?,
            ConstraintKind::Unique { .. } => {}
        }
        Ok(())
    }

    /// The condition `text` of CHECK `c` of `table`, bound once into
    /// `bound`.
    fn bound(
        &self,
        table: &QualifiedName,
        (c, check): (&ConstraintDesc, (&str, &str, &Horizon)),
        bound: &mut HashMap<QualifiedName, Cond>,
    ) -> Result<Cond> {
        if let Some(cond) = bound.get(&c.name) {
            return Ok(cond.clone());
        }
        let cond = self.check_condition(table, check)?;
        bound.insert(c.name.clone(), cond.clone());
        Ok(cond)
    }

    /// [§11.6 GR3] CHECK `c` of `desc`, with a subquery. Of table T with
    /// condition SC, it is not satisfied if and only if EXISTS (SELECT *
    /// FROM T WHERE NOT (SC)) is true. So that is evaluated, over all of T.
    fn check_table(
        self: &Arc<Self>,
        tx: &Txn,
        (desc, c): (&TableDesc, &ConstraintDesc),
        bound: &mut HashMap<QualifiedName, Cond>,
    ) -> Result<()> {
        let ConstraintKind::Check { text, names, reads, horizon } = &c.kind else { return Ok(()) };
        let cond = self.bound(&desc.name, (c, (text, names, horizon)), bound)?;
        self.read_lock(tx, &desc.name)?;
        for t in reads {
            self.read_lock(tx, t)?;
        }
        let columns = desc.columns.iter().map(|column| column.name.clone()).collect();
        let scan =
            LogicalPlan::Scan { table: desc.name.clone(), names: columns, needed: (0..desc.columns.len()).collect(), located: false };
        let falsified = LogicalPlan::Filter { cond: Cond::Not(Box::new(cond)), input: Box::new(scan) };
        let (_, _, physical) = plan(self, falsified);
        if execute(physical, self, tx.id).next().transpose()?.is_some() {
            return fail(Code::Constraint, format!("[ISO/IEC 9075:1992 §11.6 GR3] CHECK {} of {} is false for a row", c.name, desc.name));
        }
        Ok(())
    }
}
