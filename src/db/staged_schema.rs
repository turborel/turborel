//! A `<schema definition>` a session runs [ISO/IEC 9075:1992 §11.1], made
//! in its transaction [§20.1 GR6b ii, iii]. It is staged as the
//! transaction's other definitions are (`db/ddl.rs`), published as it
//! commits, and undone if it rolls back. The schema's name is held
//! exclusively until then, so no other transaction makes a schema of the
//! name, or anything in it.

use std::sync::Arc;

use super::alter::Made;
use super::ddl::{Changed, Dropped};
use super::sequences::Epochs;
use super::{Completion, Database, Session, State, long_texts};
use crate::binder::making_typed;
use crate::catalog::QualifiedName;
use crate::error::{Result, SqlState};
use crate::log::record::Change;
use crate::parser::Parser;
use crate::settings::{FUNCTION_CALLS, XQUERY_STATIC_TYPING};
use crate::txn::{LockMode, Txn};
use crate::value::datetime::Now;

impl Session {
    /// The session's own `<schema definition>` `sql`, of the schema `name`,
    /// made in its transaction, which it initiates if none is active; a
    /// statement of it, undone whole if it fails.
    pub(super) fn schema_in_transaction(&self, sql: &str, name: &str) -> Result<Completion> {
        let call = self.enter()?;
        // [EXTENSION] Counted under its user's STATEMENT LIMIT (RULES.md D1486).
        let _running = self.admit(&call)?;
        let st = call.state();
        let tx = self.ensure_transaction(st);
        call.runs(&tx);
        self.begin_in(st, &tx, false)?;
        let staged = self.stage_schema(st, &tx, sql, name);
        self.db.noted(staged.map_err(|e| st.fail_statement(&tx, &e).err().unwrap_or(e)))
    }

    /// Stages `sql`, of the schema `name`, in `tx`. It is made on the
    /// definitions published once its name is held, with those `tx` staged
    /// before, and its assertions are checked [§11.34 GR2].
    pub(in crate::db) fn stage_schema(&self, st: &Arc<State>, tx: &Txn, sql: &str, name: &str) -> Result<Completion> {
        // Its own texts read again as the session read it (RULES.md D74).
        let _calls = Parser::refusing_calls(sql, st.settings.is_on(FUNCTION_CALLS));
        // [XQuery §5.2.3] typed statically as the session asks, logged with it.
        let typed = st.settings.is_on(XQUERY_STATIC_TYPING);
        let _typed = making_typed(typed);
        st.acquire_name(tx, &QualifiedName::of_schema(name), LockMode::Exclusive)?;
        // [EXTENSION] RULES.md D3256 Its objects take the privileges of many
        // schemas as they stand.
        st.acquire_name(tx, &super::future::future_lock(), LockMode::Shared)?;
        let fresh = self.definitions(self.db.snapshot()?)?;
        let mut next = State::clone(&fresh);
        let now = self.now.get();
        let mut epochs = Epochs::fresh();
        let (owner, engines, warned, asserted, made) = next.schema(sql, (Some(&self.auth()), now), (None, &mut epochs))?;
        let next = Arc::new(next);
        let checked = |a: &QualifiedName| {
            next.check_assertion(tx, a)?;
            next.start_totals(tx, a)?;
            // Checked whole, so not again of rows written before.
            self.deferral.borrow_mut().forget(a, next.list_space())
        };
        if let Err(e) = asserted.iter().try_for_each(checked) {
            made.discard();
            return Err(e);
        }
        let change =
            Change::Schema { sql: sql.to_owned(), owner, engines, now, epochs: epochs.given(), typed, numbered: true, tags: Vec::new() };
        self.stage(&fresh, tx, Changed { next, change, made: Some(made) })?;
        Ok(schema_done(sql, warned))
    }
}

impl Database {
    /// `schema`, the `<schema definition>` `sql` owned by `implicit` if it
    /// names no AUTHORIZATION [ISO/IEC 9075:1992 §11.1 SR2b]; a datetime it
    /// writes without a displacement of `zone`, a session's, or else the
    /// database's SESSION.TIME_ZONE [§5.3 SR18].
    pub(super) fn schema_of(&self, sql: &str, (implicit, zone): (Option<&str>, Option<i16>)) -> Result<Completion> {
        let current = self.snapshot()?;
        // [DESIGN] RULES.md D2940. Refused before its tables are made.
        current.tx.taking_changes()?;
        // Its name is held, as a session's is (`Session::stage_schema`), and
        // taken before the gate is entered, so a wait for it never holds the
        // gate.
        let name = Parser::new(sql)?.in_catalog(&current.catalog_name()).schema()?.name;
        let holder = current.begin();
        // Its own texts read again as the database's value reads it (RULES.md D74).
        let _calls = Parser::refusing_calls(sql, current.settings.is_on(FUNCTION_CALLS));
        let typed = current.settings.is_on(XQUERY_STATIC_TYPING);
        let _typed = making_typed(typed);
        current.acquire_name(&holder, &QualifiedName::of_schema(&name), LockMode::Exclusive)?;
        current.acquire_name(&holder, &super::future::future_lock(), LockMode::Shared)?;
        // Published before a checkpoint can see its record or its tables.
        let _gate = current.tx.gate.enter();
        self.noted(self.change(|st| {
            // [ISO/IEC 9075-2:2023 §11.60 GR5] the clock's instant, the
            // timestamps of what it makes.
            let read = st.now(&crate::settings::NONE);
            let now = Now { zone: zone.unwrap_or(read.zone), ..read };
            let mut epochs = Epochs::fresh();
            let before = Arc::clone(&st.catalog);
            let (owner, engines, warned, asserted, _) = st.schema(sql, (implicit, now), (None, &mut epochs))?;
            let checked = st.check_new_assertions(&asserted)?;
            // Logged before it is published (RULES.md D25), and before the
            // totals its assertions keep, whose tables it makes.
            let change =
                Change::Schema { sql: sql.into(), owner, engines, now, epochs: epochs.given(), typed, numbered: true, tags: Vec::new() };
            // [EXTENSION] With the tags of the tables it made (RULES.md D4234).
            let change = super::ddl::with_made(change, &*before, &*st.catalog);
            let logged = st.log_definition(None, change);
            if let Some((probe, tx)) = checked {
                if logged.is_ok() { probe.commit(&tx)? } else { probe.rollback(&tx)? }
            }
            logged?;
            Ok(schema_done(sql, warned))
        }))
    }
}

impl State {
    /// Makes the `<schema definition>` `sql` again, as `owner` made it, run
    /// as CURRENT_TIMESTAMP was `now`. Each table is placed in the engine
    /// `engines` gives it, and given what `made` holds for it, if given, so
    /// a transaction's rows written in it are kept. Each sequence generator
    /// takes the epoch `epochs` logged, and each routine and method
    /// specification its order of creation, if they hold those.
    pub(super) fn reschema(
        &mut self,
        (sql, owner, now): (&str, &str, Now),
        engines: &[(String, String)],
        made: Option<&Made>,
        epochs: &mut Epochs,
    ) -> Result<Dropped> {
        let schema = Parser::for_stored(sql)?.schema()?.name;
        for (ident, engine) in engines {
            self.placement.insert(QualifiedName { auth: schema.clone(), ident: ident.clone() }, engine.clone());
        }
        self.schema(sql, (Some(owner), now), (made, epochs))?;
        Ok(Dropped::default())
    }
}

/// The tables of the `<schema definition>` `sql`, of which `engines` names
/// each.
pub(super) fn schema_tables(sql: &str, engines: &[(String, String)]) -> Vec<QualifiedName> {
    let Ok(schema) = Parser::for_stored(sql).and_then(|mut p| p.schema()) else { return Vec::new() };
    engines.iter().map(|(ident, _)| QualifiedName { auth: schema.name.clone(), ident: ident.clone() }).collect()
}

/// What the `<schema definition>` `sql` completes with. It warns if a grant
/// was not made, and of a text past its column (`long_texts`).
fn schema_done(sql: &str, warned: bool) -> Completion {
    let done = if warned { Completion::Warning(SqlState::PRIVILEGE_NOT_GRANTED) } else { Completion::Success };
    let schema = || Parser::for_stored(sql).and_then(|mut p| p.schema()).ok().as_ref().and_then(long_texts::of_schema);
    long_texts::warned(done, sql, schema)
}
