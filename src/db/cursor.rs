//! A session's cursors. This module declares them and opens them
//! [X3.135-1986 §8.8]. It runs FETCH [X3.135-1986 §8.6] and CLOSE
//! [X3.135-1986 §8.1], keeps the cursor position used by positioned UPDATE
//! and DELETE [X3.135-1986 §8.4, §8.11], and runs single-row SELECT
//! [X3.135-1986 §8.10]. Dynamic cursors use it too [ISO/IEC 9075:1992
//! §17.12-§17.18] (`db/dynamic.rs`).

use std::sync::{Arc, Weak};

use super::dynamic::Name;
use super::prepared::Keeping;
use super::routines::Hosted;
use super::write::Written;
use super::{
    Completion, CursorRows, DeclaredCursor, Kept, OpenCursor, Session, State, StatementContext, Stream, api, assign_targets, candidate,
    check_option, check_targets, cursor_error, plan_heard, rule, set_columns,
};
use crate::ast::{CursorSpecification, FetchOrientation, ParameterSpecification, QuerySpecification};
use crate::binder::{self, OutColumn, bind_select};
use crate::catalog::QualifiedName;
use crate::error::{At, Code, Result, fail};
use crate::exec::execute;
use crate::params::Params;
use crate::parser::Parser;
use crate::settings::FUNCTION_CALLS;
use crate::storage::{Row, RowId};
use crate::sync::lock_builtin;
use crate::txn::Txn;
use crate::value::datetime::show_in;

/// The columns of a cursor and the row it is on, if it is on one.
type Fetched = Option<(Arc<[OutColumn]>, Row)>;

/// Rows a single-row SELECT reads, enough to tell one row from more than
/// one [X3.135-1986 §8.10 GR2].
const CARDINALITY_PROBE_ROWS: usize = 2;

mod ordered;
mod updatability;

use updatability::{Wanted, check_object_columns, nameless_read_only, open_updatable, wanted};
pub(super) use updatability::{declared_updatable, movement};

impl Session {
    /// [X3.135-1986 §8.4 SR2, SR3, SR4, GR1; §8.11 SR2, SR3, SR4, GR1] The row an
    /// updatable cursor is on. The cursor must be declared, not read-only,
    /// have this table in its FROM, and be positioned on a row.
    ///
    /// The cursor's own state, as recorded at OPEN, is used rather than its
    /// text. The text may name parameters of the procedure that opened it,
    /// which this statement need not declare [X3.135-1986 §8.3 SR2, §8.8
    /// GR3a].
    pub(super) fn positioned_row(&self, cx: StatementContext<'_>, name: &Name, w: &Written, clause: &str) -> Result<RowId> {
        let (named, table) = (&w.bound.named, &w.bound.table);
        let inner = self.inner.borrow();
        let c = inner.cursors.get(name).ok_or_else(|| rule(format!("[X3.135-1986 {clause} SR2] no cursor {name} is declared")))?;
        let read_only = || rule(format!("[X3.135-1986 {clause} SR3, §8.3 SR4] cursor {name} is read-only"));
        let not_positioned = || cursor_error(&name.name, format!("[X3.135-1986 {clause} GR1] cursor {name} is not positioned on a row"));
        match &c.open {
            Some(OpenCursor { rows: CursorRows::Table(_) | CursorRows::Kept(_), .. }) => Err(read_only()),
            Some(OpenCursor { rows: CursorRows::Updatable(u), .. }) => {
                if *named != u.named {
                    return Err(rule(format!("[X3.135-1986 {clause} SR4] {named} is not the table of cursor {name} ({})", u.named)));
                }
                check_object_columns(u, w, &name.name)?;
                let storage = cx.st.storage_of(table)?;
                // The cursor's current row, if it is of the table `w` was
                // bound for (`Session::positioned_member`).
                let live = match u.current().filter(|(of, _)| *of == table) {
                    Some((_, id)) => storage.get(cx.tx.id, id)?.map(|_| id),
                    None => None,
                };
                match live {
                    Some(id) => Ok(id),
                    None => not_positioned(),
                }
            }
            None => {
                if c.updatable == Some(false) {
                    Err(read_only())
                } else {
                    not_positioned()
                }
            }
        }
    }

    /// [ISO/IEC 9075-2:2023 §14.8 SR9, §14.13 SR9] The proper subtable whose
    /// row the cursor is on, if it is on one, for a positioned UPDATE or
    /// DELETE of the typed table `table` through the updatable cursor
    /// `name`. Its `<target table>` is ONLY if `only`. The statement is then
    /// bound of that subtable (`bind_member_write`) \[§15.6 GR9, §15.7
    /// GR9\].
    ///
    /// # Errors
    ///
    /// SQLCODE -103, SQLSTATE 42000, if the target is ONLY and the cursor's
    /// table reference is not, or the other way about.
    pub(super) fn positioned_member(
        &self,
        st: &State,
        (name, table, only): (&Name, &QualifiedName, bool),
    ) -> Result<Option<QualifiedName>> {
        let inner = self.inner.borrow();
        let Some(DeclaredCursor { open: Some(OpenCursor { rows: CursorRows::Updatable(u), .. }), .. }) = inner.cursors.get(name) else {
            return Ok(None);
        };
        if u.table != *table {
            return Ok(None);
        }
        if st.catalog.table(table).is_some_and(|d| d.typed.is_some()) && u.only != only {
            let target = if only { "ONLY" } else { "not ONLY" };
            return Err(rule(format!(
                "[ISO/IEC 9075-2:2023 §14.8 SR9, §14.13 SR9] the target table {table} is {target}, as the table reference of cursor {name} is not"
            )));
        }
        Ok(u.current().filter(|(of, _)| *of != table).map(|(of, _)| of.clone()))
    }

    /// Parses `sql` as a `<cursor specification>` with the parameters
    /// `params`.
    pub(super) fn parse_cursor(st: &State, sql: &str, params: &Params) -> Result<CursorSpecification> {
        Self::parse_lexed_cursor(st, crate::lexer::lexed(sql)?, params)
    }

    /// As `parse_cursor`, of a text lexed as `lexed`.
    pub(super) fn parse_lexed_cursor(st: &State, lexed: crate::lexer::Lexed, params: &Params) -> Result<CursorSpecification> {
        params.parser(lexed, st.settings.is_on(FUNCTION_CALLS), &st.catalog_name()).cursor_specification()
    }

    /// The rows of a read-only cursor's specification, after taking
    /// shared locks on the tables it reads [X3.135-1986 §8.8 GR3b]. A
    /// prepared statement's come from the plans it keeps (`keeping`,
    /// RULES.md D45). Its physical plan is filled if its paths follow no
    /// value, or else its bound plan is filled and planned.
    pub(super) fn open_rows(
        &self,
        st: &Arc<State>,
        tx: &Txn,
        spec: &CursorSpecification,
        (params, keeping): (&Params, Option<&Keeping<'_>>),
    ) -> Result<(Vec<OutColumn>, Stream)> {
        // [ISO/IEC 9075-2:2023 §7.6 GR5] A delta table's statement runs
        // first, and the query is bound over its rows, all read now, so an
        // error of the query undoes the statement with it (RULES.md D174).
        if self.run_delta(st, tx, spec, params)? {
            let (columns, logical) = self.cursor_bound(st, spec, params, None)?;
            return Ok((columns, Stream::planned(st, tx, logical)?.read_now()?));
        }
        if let Some((columns, run, reads, slots)) = keeping.map(|k| k.physical(params)).transpose()?.flatten() {
            return Ok((columns, Stream::run(st, tx, run, (reads, slots))?));
        }
        let (columns, logical) = self.cursor_bound(st, spec, params, keeping)?;
        Ok((columns, Stream::planned(st, tx, logical)?))
    }

    /// [ISO/IEC 9075:1992 §11.8 GR8] The rows changed through each cursor
    /// still open, as its name, table and row.
    pub(super) fn cursor_changes(&self) -> Vec<(String, QualifiedName, RowId)> {
        let inner = self.inner.borrow();
        let mut rows = Vec::new();
        for (name, c) in &inner.cursors {
            if let Some(OpenCursor { rows: CursorRows::Updatable(u), .. }) = c.open.as_ref() {
                rows.extend(u.changed.iter().map(|(table, id)| (name.name.clone(), table.clone(), *id)));
            }
        }
        rows
    }

    /// Notes row `id` changed through cursor `name` [ISO/IEC 9075:1992
    /// §11.8 GR8].
    fn changed_through(&self, name: &Name, (table, id): (&QualifiedName, RowId)) {
        if let Some(DeclaredCursor { open: Some(OpenCursor { rows: CursorRows::Updatable(u), .. }), .. }) =
            self.inner.borrow_mut().cursors.get_mut(name)
        {
            u.changed.push((table.clone(), id));
        }
    }

    /// Whether an open cursor of the session reads `table`.
    pub(super) fn cursor_reads(&self, table: &QualifiedName) -> bool {
        let inner = self.inner.borrow();
        let named = inner.cursors.values().filter_map(|c| c.open.as_ref()).any(|open| match &open.rows {
            CursorRows::Table(rows) => rows.reads(table),
            CursorRows::Kept(kept) => kept.stream.reads(table),
            CursorRows::Updatable(u) => u.reads(table),
        });
        named || inner.anonymous.iter().filter_map(Weak::upgrade).any(|rows| lock_builtin(&rows).as_ref().is_some_and(|r| r.reads(table)))
    }

    /// Whether a cursor of the session is open. A transaction that reads at
    /// a snapshot for each statement keeps the one it has meanwhile,
    /// because the cursor's rows are read at it (`Txn::begin_statement`).
    pub(super) fn cursors_open(&self) -> bool {
        let inner = self.inner.borrow();
        inner.cursors.values().any(|c| c.open.is_some())
            || inner.anonymous.iter().filter_map(Weak::upgrade).any(|rows| lock_builtin(&rows).is_some())
    }

    /// [X3.135-1986 §8.8 GR3b] Before the transaction changes `table`,
    /// every open read-only cursor that reads it reads the rest of its rows
    /// (`Stream::settle`).
    pub(super) fn settle_cursors(&self, st: &State, table: &QualifiedName) {
        for written in st.written_by(table) {
            self.settle_cursors_of(&written);
        }
    }

    /// As `settle_cursors`, for `table` alone.
    fn settle_cursors_of(&self, table: &QualifiedName) {
        let mut inner = self.inner.borrow_mut();
        for c in inner.cursors.values_mut() {
            match c.open.as_mut().map(|open| &mut open.rows) {
                Some(CursorRows::Table(rows)) => rows.settle(table),
                Some(CursorRows::Kept(kept)) => kept.stream.settle(table),
                Some(CursorRows::Updatable(_)) | None => {}
            }
        }
        inner.anonymous.retain(|rows| rows.strong_count() > 0);
        for rows in inner.anonymous.iter().filter_map(Weak::upgrade) {
            if let Some(rows) = lock_builtin(&rows).as_mut() {
                rows.settle(table);
            }
        }
    }

    /// [X3.135-1986 §8.8; ISO/IEC 9075:1992 §13.2] OPEN. For a dynamic
    /// cursor it is OPEN with no `<using clause>` \[§17.14\].
    pub(super) fn open(&self, cx: StatementContext<'_>, name: &Name, params: &Params) -> Result<Completion> {
        let (text, flags, dynamic) = {
            let inner = self.inner.borrow();
            let c = inner.cursors.get(name).ok_or_else(|| rule(format!("[X3.135-1986 §8.8 SR1] no cursor {name} is declared")))?;
            (c.specification.clone(), (c.insensitive, c.scroll), c.statement.is_some())
        };
        if dynamic {
            return self.open_dynamic(cx, name, None, params);
        }
        self.open_text(cx, name, (&text, flags, None, false), params)
    }

    /// OPEN of the cursor `name`, of the `<cursor specification>` `text`,
    /// INSENSITIVE and SCROLL as `flags` say, with the parameters `params`.
    /// A dynamic cursor of a prepared statement opens from the
    /// specification and plan it keeps (`keeping`, RULES.md D45). A cursor
    /// no statement can name and through which no change can be seen,
    /// `nameless`, is read only unless its text says FOR UPDATE
    /// (`nameless_read_only`).
    pub(super) fn open_text(
        &self,
        cx: StatementContext<'_>,
        name: &Name,
        (text, flags, keeping, nameless): (&str, (bool, bool), Option<&Keeping<'_>>, bool),
        params: &Params,
    ) -> Result<Completion> {
        let StatementContext { st, tx } = cx;
        if self.inner.borrow().cursors.get(name).is_some_and(|c| c.open.is_some()) {
            return cursor_error(&name.name, format!("[X3.135-1986 §8.8 GR1] cursor {name} is already open"));
        }
        // [X3.135-1986 §8.8 GR3a] A copy of S with each parameter replaced by its value.
        let spec = Self::cursor_specification(st, text, params, keeping)?;
        let wanted = nameless_read_only(wanted(&spec, flags)?, nameless);
        let updatable = match (wanted, binder::updatable_in(&spec, &*st.catalog, &self.default_schema())) {
            (Wanted::Written | Wanted::Implicit, Some(named)) => {
                self.updatable_plan(st, &spec, params, keeping)?.map(|updating| (named, updating))
            }
            (Wanted::ReadOnly, _) | (Wanted::Written | Wanted::Implicit, None) => None,
        };
        if updatable.is_none() && wanted == Wanted::Written {
            return Err(rule(format!("[ISO/IEC 9075:1992 §13.1 SR12] cursor {name} is FOR UPDATE, but its table is not updatable")));
        }
        let is_updatable = updatable.is_some();
        let open = if let Some(found) = updatable {
            open_updatable(st, tx, &spec, found)?
        } else {
            // [X3.135-1986 §8.8 GR3b] "that table ... is effectively created".
            let (columns, rows) = self.open_rows(st, tx, &spec, (params, keeping))?;
            OpenCursor {
                columns: columns.into(),
                rows: if flags.1 { CursorRows::Kept(Kept::new(rows, st)) } else { CursorRows::Table(rows) },
            }
        };
        // [X3.135-1986 §8.8 GR3c] Open, positioned before the first row.
        let mut inner = self.inner.borrow_mut();
        let c = inner.cursors.get_mut(name).ok_or_else(|| rule(format!("[X3.135-1986 §8.8 SR1] no cursor {name} is declared")))?;
        c.updatable = Some(is_updatable);
        c.open = Some(open);
        Ok(Completion::Success)
    }

    /// [X3.135-1986 §8.6; ISO/IEC 9075:1992 §13.3] FETCH, moving the cursor
    /// as `orientation` says, into `targets`.
    pub(super) fn fetch(
        &self,
        cx: StatementContext<'_>,
        name: &Name,
        (orientation, targets): (&FetchOrientation, &[ParameterSpecification]),
        params: &mut Params,
    ) -> Result<Completion> {
        let ((), fetched) =
            self.fetch_row(cx, (name, orientation), params, |columns, p| check_targets(columns, targets, p, "§8.6 SR2", "§8.6 SR3"))?;
        match fetched {
            // [X3.135-1986 §8.6 GR2] Positioned after the last row, SQLCODE 100.
            None => Ok(Completion::NoData),
            Some((_, values)) => assign_targets(&values, targets, params, "X3.135-1986 §8.6 GR8", "X3.135-1986 §8.6 GR10"),
        }
    }

    /// [X3.135-1986 §8.6; ISO/IEC 9075:1992 §13.3] Moves the cursor `name`
    /// as `orientation` says, once `check` has accepted its columns.
    /// Returns what `check` gave, and the columns and the row it is on, if
    /// it is on one, shown in the session's time zone.
    pub(super) fn fetch_row<T>(
        &self,
        cx: StatementContext<'_>,
        (name, orientation): (&Name, &FetchOrientation),
        params: &Params,
        check: impl FnOnce(&[OutColumn], &Params) -> Result<T>,
    ) -> Result<(T, Fetched)> {
        let (to, columns) = {
            let inner = self.inner.borrow();
            let c = inner.cursors.get(name).ok_or_else(|| rule(format!("[X3.135-1986 §8.6 SR1] no cursor {name} is declared")))?;
            let to = movement(orientation, c.scroll, &|v| self.value_now(v, params, None))?;
            let Some(open) = c.open.as_ref() else {
                return cursor_error(&name.name, format!("[X3.135-1986 §8.6 GR1] cursor {name} is not open"));
            };
            (to, Arc::clone(&open.columns))
        };
        // Run with no borrow of the session held, because it may read the
        // session.
        let checked = check(&columns, params)?;
        let row = {
            let mut inner = self.inner.borrow_mut();
            let open = inner.cursors.get_mut(name).and_then(|c| c.open.as_mut());
            let open = open.ok_or_else(|| api(format!("[DESIGN] cursor {name} closed as it was fetched from")))?;
            match &mut open.rows {
                // [§13.3 SR3] A cursor not SCROLL moves NEXT alone.
                CursorRows::Table(rows) => rows.next()?,
                CursorRows::Kept(kept) => kept.fetch(to)?,
                CursorRows::Updatable(u) => u.fetch(cx.tx.id, to)?,
            }
        };
        let zone = self.now.get().zone;
        Ok((
            checked,
            row.map(|mut values| {
                show_in(&mut values, zone);
                (columns, values)
            }),
        ))
    }

    /// [X3.135-1986 §8.1] CLOSE.
    pub(super) fn close(&self, name: &Name) -> Result<Completion> {
        let mut inner = self.inner.borrow_mut();
        let c = inner.cursors.get_mut(name).ok_or_else(|| rule(format!("[X3.135-1986 §8.1 SR1] no cursor {name} is declared")))?;
        if c.open.take().is_none() {
            return cursor_error(&name.name, format!("[X3.135-1986 §8.1 GR1] cursor {name} is not open"));
        }
        Ok(Completion::Success)
    }

    /// The cursor a positioned statement's `<cursor name>` `name` names.
    /// It is the one a prepared statement running found for it [ISO/IEC
    /// 9075:1992 §17.6 GR2], an extended cursor's too, or else the one of
    /// the name.
    pub(super) fn positioned_key(&self, name: &str) -> Name {
        self.inner.borrow().dynamic.positioned.clone().filter(|k| k.name == name).unwrap_or_else(|| Name::plain(name))
    }

    /// [X3.135-1986 §8.10] SELECT ... INTO. In a program kept, its delta
    /// table's statement runs by the plans `keeping` keeps of it (RULES.md
    /// D792), and its query by those it keeps of the query (RULES.md D793).
    pub(super) fn select_into(
        &self,
        cx: StatementContext<'_>,
        (query, targets): (&QuerySpecification, &[ParameterSpecification]),
        params: &mut Params,
        keeping: Option<&Keeping<'_>>,
    ) -> Result<Completion> {
        // [ISO/IEC 9075-2:2023 §7.6 GR5] A delta table's statement runs
        // first (RULES.md D174).
        if let [crate::ast::TableReference::Delta(d)] = query.table_expression.from.as_slice() {
            self.run_delta_table(cx.st, cx.tx, d, (params, keeping))?;
        }
        let rows = if let Some(k) = keeping.and_then(Keeping::query) {
            kept_selected(cx, (query, targets), params, &k)?
        } else {
            let bound = self.bound(cx.st, params, |b| bind_select(b, query))?;
            check_targets(&bound.columns, targets, params, "§8.10 SR3", "§8.10 SR4")?;
            selected(cx, bound.plan)?
        };
        let mut rows = rows;
        match (rows.pop(), rows.is_empty()) {
            // [X3.135-1986 §8.10 GR2] No row, so the targets are not assigned.
            (None, _) => Ok(Completion::NoData),
            (Some(mut row), true) => {
                show_in(&mut row, self.now.get().zone);
                assign_targets(&row, targets, params, "X3.135-1986 §8.10 GR8", "X3.135-1986 §8.10 GR9")
            }
            (Some(_), false) => fail(Code::Cardinality, "[X3.135-1986 §8.10 GR2] the result has more than one row"),
        }
    }

    /// [X3.135-1986 §8.11] The positioned UPDATE bound as `w`, through
    /// cursor `cursor`.
    pub(super) fn update_positioned(&self, cx: StatementContext<'_>, (cursor, at): (&Name, usize), w: &Written) -> Result<Completion> {
        let StatementContext { st, tx } = cx;
        let id = self.positioned_row(cx, cursor, w, "§8.11").or_at(at)?;
        let table = &w.bound.table;
        let old = st.storage_of(table)?.get(tx.id, id)?.ok_or_else(|| api(format!("[DESIGN] row {id} of {table} vanished")))?;
        for t in w.bound.set_tables() {
            st.read_lock(tx, &t)?;
        }
        let runner = Hosted::in_db(Some(self), cx, &w.db(cx.st));
        let new = candidate(w, &old, ("ISO/IEC 9075:1992 §13.9 GR9", &runner))?;
        let mut effects = self.effects(st);
        // [ISO/IEC 9075-2:2023 §15.14 GR5] Its BEFORE triggers run first.
        let new = effects.before_updated_row(cx, (table, &set_columns(w)), (id, &old, new))?;
        // [EXTENSION] A row its key takes out of its partition is moved to
        // the one it is routed to (RULES.md D155, D156).
        if st.moves((&w.bound.named, table), &new)? {
            let mut again = std::collections::HashMap::new();
            super::partitions::move_row(cx, (w, runner.runner()), (id, &new), (&mut effects, &mut again))?;
            check_option(&w.bound.checks, [&new], ("X3.135-1986 §8.11 GR5", &runner))?;
        } else {
            st.update_row(tx, table, id, &new)?;
            check_option(&w.bound.checks, [&new], ("X3.135-1986 §8.11 GR5", &runner))?;
            effects.updated(table, id, (old, &new), &set_columns(w))?;
        }
        st.end_statement(tx, effects)?;
        self.changed_through(cursor, (table, id));
        Ok(Completion::Success)
    }

    /// [X3.135-1986 §8.4] The positioned DELETE bound as `w`, through
    /// cursor `cursor`.
    pub(super) fn delete_positioned(&self, cx: StatementContext<'_>, (cursor, at): (&Name, usize), w: &Written) -> Result<Completion> {
        let StatementContext { st, tx } = cx;
        let id = self.positioned_row(cx, cursor, w, "§8.4").or_at(at)?;
        let table = &w.bound.table;
        let old = st.storage_of(table)?.get(tx.id, id)?.ok_or_else(|| api(format!("[DESIGN] row {id} of {table} vanished")))?;
        let mut effects = self.effects(st);
        // [ISO/IEC 9075-2:2023 §15.8 GR2] Its BEFORE triggers run first.
        effects.before_deleted_row(cx, table, (id, &old))?;
        st.delete_row(tx, table, id)?;
        effects.deleted(table, id, old)?;
        st.end_statement(tx, effects)?;
        // [X3.135-1986 §4.12] The cursor is before the next row.
        if let Some(DeclaredCursor { open: Some(OpenCursor { rows: CursorRows::Updatable(u), .. }), .. }) =
            self.inner.borrow_mut().cursors.get_mut(cursor)
        {
            u.deleted();
            u.changed.push((table.clone(), id));
        }
        Ok(Completion::Success)
    }

    /// [X3.135-1986 §8.3] `<declare cursor>`. In SQL-86 cursors belong to the
    /// `<module>` [X3.135-1986 §7.1]. Here they belong to the session.
    ///
    /// # Errors
    ///
    /// The declaration does not parse, or the cursor is already declared.
    pub fn declare_cursor(&self, sql: &str) -> Result<()> {
        self.logged(sql, || self.declared_unlogged(sql))
    }

    /// `declare_cursor`'s work, whose entry in its user's log it keeps.
    fn declared_unlogged(&self, sql: &str) -> Result<()> {
        let call = self.enter()?;
        // [EXTENSION] Counted under its user's STATEMENT LIMIT (RULES.md D1486).
        let _running = self.admit(&call)?;
        let d = Parser::new(sql)?.in_catalog(&call.state().catalog_name()).declare_cursor()?;
        let mut inner = self.inner.borrow_mut();
        let name = Name::plain(&d.name);
        if inner.cursors.contains_key(&name) {
            return Err(rule(format!("[X3.135-1986 §8.3 SR1] cursor {} is already declared", d.name)));
        }
        // [ISO/IEC 9075:1992 §17.12] A cursor of a `<statement name>` is a
        // dynamic cursor.
        let statement = super::dynamic::declared_statement(&d.specification).map(|s| Name::plain(&s));
        // Known now only if the text parses without the opening procedure's
        // parameters. Otherwise it is parsed, and any error reported, at OPEN.
        let parsed = Parser::for_stored(&d.specification).and_then(|mut p| p.cursor_specification()).ok();
        let updatable = parsed.map(|c| declared_updatable(&c, (d.insensitive, d.scroll))).transpose()?;
        let (insensitive, scroll) = (d.insensitive, d.scroll);
        inner
            .cursors
            .insert(name, DeclaredCursor { specification: d.specification, insensitive, scroll, updatable, open: None, statement });
        Ok(())
    }
}

/// The rows, `CARDINALITY_PROBE_ROWS` at most, of `plan`, a SELECT ...
/// INTO's query bound. It is planned and run after taking shared locks on
/// the columns it reads [X3.135-1986 §8.10 GR1].
///
/// # Errors
///
/// If a lock is not granted, and as `execute`.
fn selected(cx: StatementContext<'_>, plan: crate::logical::LogicalPlan) -> Result<Vec<Row>> {
    let (optimized, _, physical) = plan_heard(cx.st, plan, Some(cx.tx.stop.warnings()));
    for (t, needed) in optimized.columns_read() {
        cx.st.read_lock_of(cx.tx, (&t, needed))?;
    }
    execute(physical, cx.st, cx.tx.id).take(CARDINALITY_PROBE_ROWS).collect()
}

/// The rows, `CARDINALITY_PROBE_ROWS` at most, of the SELECT ... INTO
/// `query` of a program kept, over a delta table, by what `k` keeps of it
/// (RULES.md D793). It runs its physical plan, kept or learning, or else
/// plans its bound plan kept.
///
/// # Errors
///
/// As `select_into`.
fn kept_selected(
    cx: StatementContext<'_>,
    (query, targets): (&QuerySpecification, &[ParameterSpecification]),
    params: &mut Params,
    k: &Keeping<'_>,
) -> Result<Vec<Row>> {
    if let Some((columns, run, reads, slots)) = k.physical(params)? {
        check_targets(&columns, targets, params, "§8.10 SR3", "§8.10 SR4")?;
        let mut stream = Stream::run(cx.st, cx.tx, run, (reads, slots))?;
        let mut rows = Vec::with_capacity(CARDINALITY_PROBE_ROWS);
        while rows.len() < CARDINALITY_PROBE_ROWS
            && let Some(row) = stream.next()?
        {
            rows.push(row);
        }
        return Ok(rows);
    }
    let (columns, plan) = k.query_bound(params, |b| bind_select(b, query))?;
    check_targets(&columns, targets, params, "§8.10 SR3", "§8.10 SR4")?;
    selected(cx, plan)
}
