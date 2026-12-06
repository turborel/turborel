//! \[EXTENSION\] [ISO/IEC 9075:1992 §14.1, §16.1, §16.2, §16.4, §4.28,
//! §4.30] The SET statements of a session. SET TRANSACTION sets the access
//! mode and isolation level of its next transaction. SET SCHEMA sets the
//! default schema of unqualified names. There are also SET CATALOG, SET
//! SESSION AUTHORIZATION, the SET of a setting, and SET DATABASE (RULES.md
//! D36).

use std::sync::Arc;

use super::{Session, State};
use crate::ast::{AccessMode, IsolationLevel, SqlStatement, TableName, TransactionModes, ValueSpecification};
use crate::binder::qualify;
use crate::error::{Code, Result, SqlError, SqlState, fail, fail_with};
use crate::lexer::{Tok, authorization_identifier, delim, lex};
use crate::params::{ParameterType, Params};
use crate::txn::{Reading, SessionEnd, Stop};
use crate::value::{DataType, Value};

/// [ISO/IEC 9075:1992 §4.28] The access mode and isolation level of a
/// transaction. Unless SET TRANSACTION said otherwise, it is READ WRITE,
/// of the level TRANSACTION.ISOLATION says, READ COMMITTED by default
/// [§12.3 GR6c iii 2B].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransactionMode {
    /// Its access mode.
    pub access: AccessMode,
    /// The isolation level asked for [§14.1 GR5]. SERIALIZABLE runs as
    /// itself, and REPEATABLE READ as snapshot isolation. READ COMMITTED and
    /// READ UNCOMMITTED run with a snapshot for each statement (`Reading`).
    pub isolation: IsolationLevel,
}

impl TransactionMode {
    /// \[EXTENSION\] How a transaction of these modes reads [§14.1 GR5]. It
    /// shows none of the phenomena its level would not show [§4.28, Table 9].
    pub(crate) fn reading(self) -> Reading {
        match self.isolation {
            IsolationLevel::Serializable => Reading::Serializable,
            IsolationLevel::RepeatableRead => Reading::Snapshot,
            IsolationLevel::ReadCommitted | IsolationLevel::ReadUncommitted => Reading::Statement,
        }
    }
}

impl TransactionMode {
    /// The modes of a transaction of `isolation` that names no access mode:
    /// READ ONLY under READ UNCOMMITTED, else READ WRITE [§14.1 SR4].
    pub(crate) fn of(isolation: IsolationLevel) -> TransactionMode {
        let access = if isolation == IsolationLevel::ReadUncommitted { AccessMode::ReadOnly } else { AccessMode::ReadWrite };
        TransactionMode { access, isolation }
    }
}

impl Default for TransactionMode {
    fn default() -> TransactionMode {
        TransactionMode { access: AccessMode::ReadWrite, isolation: IsolationLevel::ReadCommitted }
    }
}

impl Session {
    /// \[DESIGN\] Whether this session's transactions leave the
    /// collection of their garbage to `collect`, which a server calls once
    /// it has sent the reply of the statement that ended one (RULES.md
    /// D450). It is off at first. Another transaction's end collects their
    /// tables too, if `collect` is not called.
    pub fn collect_after_reply(&self, later: bool) {
        self.stop.set_collect_later(later);
    }

    /// \[DESIGN\] Collects the garbage of the tables its own transactions
    /// wrote since it last collected, as their ends would have, each once a
    /// batch of garbage is due (RULES.md D29, D450, D451, D453). The others
    /// awaiting collection are the maintenance job's pass's (D920). It
    /// never fails, and what it cannot collect waits for the next.
    pub fn collect(&self) {
        if let Ok(call) = self.enter() {
            let owed = self.stop.owed();
            if !owed.is_empty() {
                call.state().gc_owed(&owed);
            }
        }
    }
}

impl Session {
    /// [ISO/IEC 9075:1992 §14.1] SET TRANSACTION, which sets the modes of
    /// the next transaction. The isolation level is TRANSACTION.ISOLATION's
    /// if none is written, which conforms to \[SR2\] only as SERIALIZABLE.
    /// The access mode, if none is written, is READ ONLY under READ
    /// UNCOMMITTED, else READ WRITE \[SR4\]. A `<diagnostics size>` is
    /// checked \[SR5, GR2\]. A statement reports one condition, its error,
    /// so never more than any limit of at least 1 allows \[GR6, GR7\].
    ///
    /// # Errors
    ///
    /// SQLCODE -917 if a transaction is active \[GR1\]; -103 if the
    /// `<number of conditions>` is not exact with scale 0 \[SR5\]; -301 if it
    /// is less than 1 \[GR2\].
    pub(super) fn set_transaction(&self, modes: &TransactionModes, params: &Params) -> Result<()> {
        if self.inner.borrow().tx.is_some() {
            return fail(Code::TransactionState, "[ISO/IEC 9075:1992 §14.1 GR1] SET TRANSACTION while a transaction is active".to_owned());
        }
        if let Some(size) = &modes.diagnostics {
            let (n, data_type) = self.value_now(size, params, None)?;
            if !matches!(data_type, DataType::Exact { scale: 0, .. }) {
                return fail(
                    Code::SyntaxRule,
                    "[ISO/IEC 9075:1992 §14.1 SR5] the <number of conditions> is exact numeric with scale 0".to_owned(),
                );
            }
            if n.as_f64().is_none_or(|n| n < 1.0_f64) {
                return fail_with(
                    Code::Data,
                    SqlState::INVALID_CONDITION_NUMBER,
                    format!("[ISO/IEC 9075:1992 §14.1 GR2] the <number of conditions> {n} is less than 1"),
                );
            }
        }
        let isolation = match modes.isolation {
            Some(isolation) => isolation,
            None => self.isolation(&*self.db.snapshot()?),
        };
        let chosen = TransactionMode::of(isolation);
        self.next.set(Some(TransactionMode { access: modes.access.unwrap_or(chosen.access), isolation }));
        Ok(())
    }

    /// The modes of the active transaction, if one is.
    pub fn transaction_mode(&self) -> Option<TransactionMode> {
        self.inner.borrow().tx.as_ref().map(|_| self.mode.get())
    }

    /// The modes the transaction it begins now takes. They are those SET
    /// TRANSACTION gave since the last ended, or the defaults [§12.3 GR6c
    /// iii 2].
    pub(super) fn begin_mode(&self, st: &State) {
        self.mode.set(self.next.take().unwrap_or_else(|| TransactionMode::of(self.isolation(st))));
    }

    /// [ISO/IEC 9075-2:2023 §9.17 GR12] An index's, a user's or SET
    /// DATABASE's statement changes the definitions as an SQL-schema
    /// statement does, so it is refused while the current transaction is
    /// READ ONLY. It begins no transaction, so with none active it runs.
    ///
    /// # Errors
    ///
    /// SQLCODE -917 if the transaction active is READ ONLY.
    pub(super) fn may_define(&self) -> Result<()> {
        if self.transaction_mode().is_some_and(|m| m.access == AccessMode::ReadOnly) {
            return fail(Code::TransactionState, "[ISO/IEC 9075-2:2023 §9.17 GR12] the transaction is READ ONLY".to_owned());
        }
        Ok(())
    }

    /// [ISO/IEC 9075:1992 §13.6-§13.10 GR1, §12.3 GR6c v] In a READ ONLY
    /// transaction, no statement changes data but a temporary table's, nor
    /// a schema. Nor does an index's, a user's or SET DATABASE, as an
    /// SQL-schema statement does not [ISO/IEC 9075-2:2023 §9.17 GR12].
    ///
    /// # Errors
    ///
    /// SQLCODE -917 if `stmt` would.
    pub(super) fn may_run(&self, st: &State, stmt: &SqlStatement) -> Result<()> {
        let temporary =
            |table: &TableName| st.catalog.table(&qualify(table, &self.default_schema())).is_some_and(|t| t.temporary.is_some());
        let (changes, rule) = match stmt {
            SqlStatement::Insert(ins) => (!temporary(&ins.table), "§13.8 GR1"),
            SqlStatement::Merge(merge) => (!temporary(&merge.target), "§14.12 GR1"),
            SqlStatement::UpdateSearched { table, .. } => (!temporary(table), "§13.10 GR1"),
            SqlStatement::UpdatePositioned { table, .. } => (!temporary(table), "§13.9 GR1"),
            SqlStatement::DeleteSearched { table, .. } => (!temporary(table), "§13.7 GR1"),
            SqlStatement::DeletePositioned { table, .. } => (!temporary(table), "§13.6 GR1"),
            SqlStatement::Truncate { table, .. } => (!temporary(table), "§14.10 GR1"),
            SqlStatement::Drop { .. } | SqlStatement::AlterTable { .. } | SqlStatement::Schema { .. } => (true, "§12.3 GR6c v"),
            // [ISO/IEC 9075-2:2023 §9.17 GR12] An index's, a user's or the
            // database's setting's statement changes the definitions as an
            // SQL-schema statement does, so it is refused as one is.
            SqlStatement::Index(_) | SqlStatement::User(_) | SqlStatement::SetDatabase { .. } => (true, "§9.17 GR12"),
            SqlStatement::Open(_)
            | SqlStatement::Fetch { .. }
            | SqlStatement::Close(_)
            | SqlStatement::Select { .. }
            | SqlStatement::Commit
            | SqlStatement::Rollback
            | SqlStatement::Savepoint(_)
            | SqlStatement::SetConstraints { .. }
            | SqlStatement::SetTransaction(_)
            | SqlStatement::SetSchema(_)
            | SqlStatement::SetCollation(_)
            | SqlStatement::SetTransformGroup(_)
            | SqlStatement::SetCatalog(_)
            | SqlStatement::SetTimeZone(_)
            | SqlStatement::Locator { .. }
            | SqlStatement::SetSessionAuthorization(_)
            | SqlStatement::SetRole(_)
            | SqlStatement::Connection(_)
            | SqlStatement::SetSetting { .. }
            | SqlStatement::Served(_)
            | SqlStatement::GetDiagnostics(_)
            | SqlStatement::Execute(_)
            | SqlStatement::ExecuteGql(_)
            | SqlStatement::Return(_)
            // [ISO/IEC 9075-2:2023 §9.18 GR6h] a procedure that possibly
            // modifies SQL-data is refused in a read-only transaction as
            // the statements of its body are.
            | SqlStatement::Call(_)
            // Each statement within is checked as it runs.
            | SqlStatement::Control(_)
            | SqlStatement::Signal(_)
            | SqlStatement::DeclareTable(_) => (false, ""),
            SqlStatement::Dynamic(d) => super::dynamic::changed_table(d).map_or((false, ""), |(table, rule)| (!temporary(table), rule)),
        };
        if changes && self.mode.get().access == AccessMode::ReadOnly {
            return Err(read_only(stmt, rule));
        }
        // [DESIGN] RULES.md D1481, D1482. Admitted as its operator bounds the database.
        if changes { self.admitted(st, stmt) } else { Ok(()) }
    }

    /// [ISO/IEC 9075:1992 §16.2] SET SCHEMA. The value of `v`, without
    /// leading or trailing spaces \[GR1\], is a `<schema name>`. It becomes
    /// the default schema of the unqualified names of the statements the
    /// session runs after \[GR3b\]. The name is an `<identifier>`, a regular
    /// one in upper case, or one qualified by the name of the one catalog
    /// [GR3a, §16.1]. The schema need not exist yet.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if `v` is not a character string \[SR1\]; -301 if its
    /// value is not a `<schema name>` (SQLSTATE 3F000) \[GR2\], or names
    /// another catalog (3D000).
    pub(super) fn set_schema(&self, st: &State, v: &ValueSpecification, params: &Params) -> Result<()> {
        // [ISO/IEC 9075:1992 §17.6 GR5u] a `?` is CHARACTER VARYING.
        let (value, data_type) = self.value_in(st, v, params, Some(ParameterType::Varying))?;
        if !data_type.is_character() {
            return fail(Code::SyntaxRule, "[ISO/IEC 9075:1992 §16.2 SR1] SET SCHEMA takes a character string".to_owned());
        }
        let invalid = || {
            fail_with(
                Code::Data,
                SqlState::INVALID_SCHEMA_NAME,
                format!("[ISO/IEC 9075:1992 §16.2 GR2] {} is not a <schema name>", value.to_literal()),
            )
        };
        let Value::Char(s) = &value else { return invalid() };
        let Ok(tokens) = lex(s.trim_matches(' ')) else { return invalid() };
        let toks: Vec<&Tok> = tokens.iter().map(|t| &t.tok).collect();
        let schema = match toks.as_slice() {
            [Tok::Identifier(schema), Tok::End] => schema,
            [Tok::Identifier(catalog), Tok::Delimiter(delim::PERIOD), Tok::Identifier(schema), Tok::End] => {
                let ours = st.settings.get(crate::settings::CATALOG_NAME).to_string();
                if *catalog != ours.trim_end() {
                    return fail_with(
                        Code::Data,
                        SqlState::INVALID_CATALOG_NAME,
                        format!("[ISO/IEC 9075:1992 §16.2 GR3a] the one catalog is {}, not {catalog}", ours.trim_end()),
                    );
                }
                schema
            }
            _ => return invalid(),
        };
        self.schema.replace(schema.clone());
        Ok(())
    }

    /// [ISO/IEC 9075:1992 §16.1] SET CATALOG `v`. The one catalog is the
    /// default catalog already, and a name of another is no valid
    /// `<catalog name>` [§5.4 SR20] \[GR2\]. It begins no transaction.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if `v` is no character string \[SR1\]; SQLSTATE 3D000
    /// if its value, trimmed, is not the one catalog's name.
    pub(super) fn set_catalog(&self, st: &State, v: &ValueSpecification, params: &Params) -> Result<()> {
        let (value, data_type) = self.value_in(st, v, params, Some(ParameterType::Varying))?;
        if !data_type.is_character() {
            return fail(Code::SyntaxRule, "[ISO/IEC 9075:1992 §16.1 SR1] SET CATALOG takes a character string".to_owned());
        }
        let ours = st.settings.get(crate::settings::CATALOG_NAME).to_string();
        let named = |s: &str| {
            lex(s.trim_matches(' '))
                .ok()
                .and_then(|t| if let [one, end] = t.as_slice() { (end.tok == Tok::End).then(|| one.tok.clone()) } else { None })
        };
        if let Value::Char(s) = &value
            && named(s) == Some(Tok::Identifier(ours.trim_end().to_owned()))
        {
            return Ok(());
        }
        fail_with(
            Code::Data,
            SqlState::INVALID_CATALOG_NAME,
            format!("[ISO/IEC 9075:1992 §16.1 GR2, §5.4 SR20] {} is not the one catalog, {}", value.to_literal(), ours.trim_end()),
        )
    }

    /// [ISO/IEC 9075:1992 §16.4] SET SESSION AUTHORIZATION `v`. The
    /// identifier `v`'s value writes, trimmed, becomes both the session's
    /// SQL-session user identifier and its current user identifier, with no
    /// current role [ISO/IEC 9075-2:2023 §19.2 GR8]. A session sets the one
    /// it began with. One begun by the database's owner sets any other
    /// (RULES.md D43) \[GR4\]. It begins no transaction.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if `v` is not a character string \[SR1\]; SQLSTATE
    /// 25000 in a transaction \[GR1\]; 28000 if its value is no
    /// `<authorization identifier>` \[GR3\], is a role's name, not a user's
    /// [ISO/IEC 9075-2:2023 §19.2 GR5, IA165], or the session was not begun
    /// by the owner and names another \[GR5\].
    pub(super) fn set_session_authorization(&self, v: &ValueSpecification, params: &Params) -> Result<()> {
        let (value, data_type) = self.value_now(v, params, Some(ParameterType::Varying))?;
        if !data_type.is_character() {
            return fail(Code::SyntaxRule, "[ISO/IEC 9075:1992 §16.4 SR1] SET SESSION AUTHORIZATION takes a character string".to_owned());
        }
        if self.transaction().is_some() {
            return fail(Code::TransactionState, "[ISO/IEC 9075:1992 §16.4 GR1] SET SESSION AUTHORIZATION in a transaction".to_owned());
        }
        let refused = |why: String| fail_with(Code::Privilege, SqlState::INVALID_AUTHORIZATION, why);
        let named = if let Value::Char(s) = &value { authorization_identifier(s.trim_matches(' ')).ok() } else { None };
        let Some(name) = named else {
            return refused(format!("[ISO/IEC 9075:1992 §16.4 GR3] {} is not an <authorization identifier>", value.to_literal()));
        };
        if self.db.snapshot()?.catalog.roles().is_role(&name) {
            return refused(format!("[ISO/IEC 9075-2:2023 §19.2 GR5] {name} is a role's name, not a user identifier"));
        }
        let owner = self.db.owner()?;
        if name != self.started && owner.as_deref() != Some(self.started.as_str()) {
            let msg = format!(
                "[ISO/IEC 9075:1992 §16.4 GR5] a session begun by {} sets no authorization identifier but its own: only the database's owner's does",
                self.started
            );
            return refused(msg);
        }
        self.user_identifier.replace(name.clone());
        self.auth.replace(name);
        self.role.replace(None);
        self.stop.ask_as(self.authorization());
        Ok(())
    }

    /// \[EXTENSION\] SET of a setting (RULES.md D36). This session's own
    /// value of the setting `name`, one a session may set, becomes the
    /// value of `value`, or, for none (DEFAULT), the database's again. Like
    /// SET SCHEMA it begins no transaction, and ROLLBACK does not undo it.
    /// It takes effect as the setting says (`Effect`).
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if there is no such setting, or it is the database's
    /// alone; -301 if the value is not of its kind or range.
    pub(super) fn set_named(&self, st: &State, name: &str, value: Option<&ValueSpecification>, params: &Params) -> Result<()> {
        let settings = &st.settings;
        let Some(definition) = settings.key(name).and_then(|k| settings.definition(k)) else {
            return fail(Code::SyntaxRule, format!("[DESIGN] there is no setting {name}"));
        };
        // [DESIGN] What bounds extensions, and a host plug-in's settings,
        // are the host's (RULES.md D173, D281).
        if settings.host_only(&definition.name) {
            return fail(Code::Privilege, format!("[DESIGN] {} is the node's, which the host sets; SQL may not", definition.name));
        }
        if !definition.per_session {
            let msg = format!("[DESIGN] {} is the database's, which a session does not set for itself", definition.name);
            return fail(Code::SyntaxRule, msg);
        }
        let given = value.map(|v| self.value_now(v, params, None)).transpose()?;
        if let Some((v, _)) = &given {
            // [EXTENSION] A displacement refused, the null value too, is refused as SET TIME ZONE refuses
            // it, with SQLSTATE 22009, and leaves the one set before [ISO/IEC 9075-2:2023 §19.4 GR1b ii].
            let zone = matches!(definition.kind, crate::settings::Kind::Displacement);
            crate::settings::accepted(&definition.name, &definition.kind, v).map_err(|e| {
                let refused = SqlError { code: Code::Data, ..e };
                if zone { refused.with_state(SqlState::INVALID_TIME_ZONE_DISPLACEMENT) } else { refused }
            })?;
        }
        self.own.borrow_mut().set(settings, name, given.as_ref().map(|(v, _)| v))
    }

    /// \[EXTENSION\] SET DATABASE (RULES.md D36, D43). The database's value
    /// of the setting `name`, any setting, becomes the value of `value`,
    /// or, for none (DEFAULT), its default again. Only the owner runs it,
    /// and a holder of OPERATOR for the operator's settings (RULES.md
    /// D3003, D3350), outside a transaction, as `Database::set_setting` sets it,
    /// and it is kept with the definitions.
    ///
    /// # Errors
    ///
    /// Those of `as_operator`; SQLCODE -103 if there is no such setting, or
    /// it is fixed once the database is created or is ARCHIVE.TIMELINE
    /// (RULES.md D1597); -301 if the value is not of its kind or range, or
    /// names what is not registered; -104, SQLSTATE 42T02, of an
    /// ARCHIVE.TARGET the node's BACKUP.TARGETS does not allow (RULES.md
    /// D3053); the other errors of
    /// `Database::set_setting`.
    pub(super) fn set_database(&self, st: &State, name: &str, value: Option<&ValueSpecification>, params: &Params) -> Result<()> {
        self.may_define()?;
        let settings = &st.settings;
        let found = settings.key(name).and_then(|k| settings.definition(k));
        // [EXTENSION] A setting the host alone gives, as the hold, passes a
        // holder of OPERATOR on to the refusal the owner meets, as SQL sets
        // it for no one (RULES.md D3351).
        let host = found.is_some_and(|d| settings.host_only(&d.name));
        self.as_operator("SET DATABASE", host || crate::db::operator_setting(name))?;
        let Some(definition) = found else {
            return fail(Code::SyntaxRule, format!("[DESIGN] there is no setting {name}"));
        };
        if host {
            return fail(Code::Privilege, host_set(&definition.name));
        }
        if let Some(refused) =
            (definition.effect == crate::settings::Effect::Creation).then(|| st.creation_refused(&definition.name)).flatten()
        {
            return fail(Code::SyntaxRule, refused);
        }
        self.db.timeline_refused(&definition.name, Code::SyntaxRule)?;
        let Some(given) = value else { return self.db.reset_setting(&definition.name) };
        let (v, _) = self.value_in(st, given, params, None)?;
        crate::settings::accepted(&definition.name, &definition.kind, &v).map_err(|e| SqlError { code: Code::Data, ..e })?;
        self.db.archive_target_allowed(&definition.name, &v)?;
        // A value the database refuses, as a name nothing is registered
        // under, is the statement's data exception, not the API's misuse.
        self.db.set_setting(&definition.name, &v).map_err(|e| if e.code == Code::Api { SqlError { code: Code::Data, ..e } } else { e })
    }

    /// \[DESIGN\] What cancels this session's statements (RULES.md D44). It
    /// is a handle any thread may hold, whose `Stop::cancel` stops the
    /// statement running then, or the fetch of its cursor. That fails
    /// (SQLCODE -920) and is undone, and its transaction goes on.
    pub fn canceller(&self) -> Arc<Stop> {
        Arc::clone(&self.stop)
    }

    /// [ISO/IEC 9075:1992 §4.30] The default schema of its unqualified
    /// names, its authorization identifier's until SET SCHEMA sets another.
    pub fn default_schema(&self) -> String {
        self.schema.borrow().clone()
    }
}

/// \[DESIGN\] The refusal of SET DATABASE of `name`, a setting the host
/// alone gives, to the owner and a holder of OPERATOR alike. It says where
/// the setting is given, as the node's own stop and bounds are set from the
/// host and never by SQL (RULES.md D2485, D3351).
fn host_set(name: &str) -> String {
    format!(
        "[DESIGN] RULES.md D3351: {name} is the node's own, which SQL sets for no one; \
         its operator gives it by turboreld's --set or configuration file, which SIGHUP reads again"
    )
}

/// SQLCODE -917 of `stmt`, refused by `rule` in a READ ONLY transaction.
/// TRUNCATE TABLE and MERGE take SQL:2023's subclass, which they name.
/// The statements refused as SQL-schema statements are cited from SQL:2023
/// and take its SQLSTATE 25000 \[§9.17 GR12\].
fn read_only(stmt: &SqlStatement, rule: &str) -> SqlError {
    if let SqlStatement::Truncate { .. } | SqlStatement::Merge(_) = stmt {
        let msg = format!("[ISO/IEC 9075-2:2023 {rule}] the transaction is READ ONLY");
        return SqlError::new(Code::TransactionState, msg).with_state(SqlState::READ_ONLY_TRANSACTION);
    }
    if let SqlStatement::Index(_) | SqlStatement::User(_) | SqlStatement::SetDatabase { .. } = stmt {
        return SqlError::new(Code::TransactionState, format!("[ISO/IEC 9075-2:2023 {rule}] the transaction is READ ONLY"));
    }
    SqlError::new(Code::TransactionState, format!("[ISO/IEC 9075:1992 {rule}] the transaction is READ ONLY"))
}

/// [X3.135-1986 §7.1 GR2] when the program stops calling, a COMMIT or a
/// ROLLBACK is performed; which one is implementor-defined (`SessionEnd`).
impl Drop for Session {
    fn drop(&mut self) {
        // [EXTENSION] Its debugger, if one is attached, told it ended (RULES.md D1010).
        self.stop.debugged().end();
        // [DESIGN] With no call to enter, its transaction is ended all the same (RULES.md D1259).
        let Ok(call) = self.enter() else { return self.end_unentered() };
        let st = call.state();
        // Drop cannot return an error. A failed commit has rolled back, and a
        // failed undo has marked its tables damaged, so neither goes unnoticed.
        // Of a database closed, or whose files another opened since, it rolls back in memory (RULES.md D56).
        let _ = match (self.ending(st), st.files.is_fenced()) {
            (SessionEnd::Commit, false) => self.commit_in(st),
            (SessionEnd::Commit, true) | (SessionEnd::Rollback, _) => self.rollback_in(st),
        };
    }
}
