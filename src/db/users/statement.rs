//! \[EXTENSION\] The user statements a session runs, CREATE, ALTER and
//! DROP USER, ALTER DATABASE and the statements of backups (RULES.md D43).
//! The owner runs each. A holder of USER_ADMIN runs CREATE, ALTER and DROP
//! USER, ALTER USER SET STATEMENT LOG among them (RULES.md D2980), of the
//! users it manages, checked in the change that makes them
//! (`users/admin.rs`, RULES.md D2743). A holder of REPLICATION_ADMIN runs
//! ALTER DATABASE REPLICATION (`users/replication_admin.rs`, RULES.md
//! D2952), and a holder of OPERATOR REPLICATION PRIMARY TO (RULES.md
//! D3002, D3010). ALTER USER ... PROTECTED is the owner's alone
//! (`users/protected.rs`, RULES.md D3062). Of a user the node's
//! USERS.PINNED names, a change of its sign-in or protection and DROP USER
//! are refused to everyone (`users/pinned.rs`, RULES.md D3382).

use super::admin::{Asker, Given};
use super::{Act, UserLimits, sign_in};
use crate::ast::UserStatement;
use crate::db::{Completion, Session};
use crate::error::{At, Code, Result, SqlError, fail};

impl Session {
    /// \[EXTENSION\] Runs the user statement `stmt`, ALTER DATABASE, or a
    /// statement of backups, outside a transaction. ALTER DATABASE OWNER TO
    /// is the owner's alone, ALTER DATABASE REPLICATION the owner's and a
    /// holder's of REPLICATION_ADMIN (RULES.md D2952), REPLICATION PRIMARY
    /// TO a holder's of OPERATOR too (RULES.md D3002, D3010), and CREATE,
    /// ALTER and DROP USER the owner's and a holder's of USER_ADMIN
    /// (RULES.md D2743).
    ///
    /// # Errors
    ///
    /// SQLCODE -917 in a transaction; -104 if the session's identifier is
    /// not the owner's, nor a holder's of the role that permits the
    /// statement; -104, SQLSTATE 42T01, if a holder names a user it does
    /// not manage, or a holder of OPERATOR runs an ALTER DATABASE it does
    /// not permit; -104, SQLSTATE 42T03, 42T04 or 42T05, of a user the
    /// node pins (`State::may_change_pinned`); -910 if no `Credentials`
    /// plug-in is set to make a verifier; those of `Database::create_user`, `set_verifier`,
    /// `drop_user`, `refuse_certificates_before`, `Session::set_owner`,
    /// `reconfigure`, `hand_over`.
    pub(in crate::db) fn user_statement(&self, stmt: &UserStatement) -> Result<Completion> {
        if let Some(done) = self.backup_statement(stmt)? {
            return Ok(done);
        }
        if matches!(stmt, UserStatement::Owner { .. }) {
            self.as_owner("ALTER DATABASE")?;
            return self.database_statement(stmt);
        }
        if matches!(stmt, UserStatement::Members { .. } | UserStatement::Primary { .. }) {
            self.as_replication_admin(matches!(stmt, UserStatement::Primary { .. }))?;
            return self.database_statement(stmt);
        }
        if self.inner.borrow().tx.is_some() {
            return fail(Code::TransactionState, "[EXTENSION] a user statement runs outside a transaction: commit or roll back first");
        }
        let me = self.auth().clone();
        let asker = Asker::Session(&me);
        // Checked first so no verifier is made for a statement refused, and
        // again in the change that makes it. A user the node pins is
        // refused to everyone, the owner too, as USERS.PINNED holds as the
        // statement begins (RULES.md D3382).
        let seen = self.db.snapshot()?;
        seen.may_change_pinned(stmt)?;
        if let Some(((name, at), act)) = target(stmt) {
            seen.may_manage(asker, name, act).or_at(*at)?;
        }
        self.managed_statement(asker, stmt)?;
        Ok(Completion::Success)
    }

    /// CREATE, ALTER or DROP USER `stmt`, asked by `asker`.
    fn managed_statement(&self, asker: Asker<'_>, stmt: &UserStatement) -> Result<()> {
        let verified = |name: &str, password: &str| {
            let credentials = self.db.credentials().ok_or_else(|| {
                SqlError::new(Code::Api, "[EXTENSION] no credentials plug-in is set to keep a password (Database::set_credentials)")
            })?;
            credentials.verifier(name, password)
        };
        match stmt {
            UserStatement::Create { name: (name, at), password, certificate, limits, role } => {
                let role = self.default_role_named(name, role.as_ref())?.role();
                let proof = password.as_ref().map(|p| verified(name, p)).transpose()?.unwrap_or_default();
                let way = sign_in::written((password.is_some(), *certificate));
                self.db.create_signing_in(asker, name, (&proof, way), (UserLimits::default().with(limits), role)).or_at(*at)
            }
            UserStatement::SignIn { name: (name, at), by } => {
                let proof = by.password.as_ref().and_then(Option::as_ref).map(|p| verified(name, p)).transpose()?;
                let way = sign_in::written((by.password.is_some(), by.certificate));
                self.db.sign_in_as(asker, name, way, proof.as_deref()).or_at(*at)
            }
            UserStatement::Properties { name: (name, at), limits, role } => {
                let role = self.default_role_named(name, role.as_ref())?;
                self.db.change_user_properties(asker, name, limits, role).or_at(*at)
            }
            UserStatement::Alter { name: (name, at), password } => {
                let proof = verified(name, password)?;
                self.db.user((name, Some(&proof)), (Act::Change, asker), Default::default()).or_at(*at)
            }
            UserStatement::RoleCreator { name: (name, at), allowed } => self.role_creator(asker, name, *allowed).or_at(*at),
            UserStatement::Cutoff { name: (name, at), cutoff } => self.cutoff_statement(asker, name, cutoff.as_ref()).or_at(*at),
            UserStatement::Protected { name: (name, at), protected } => self.protect_user((name, *at), *protected),
            UserStatement::StatementLog { name: (name, at), on } => self.db.statement_log_by(asker, name, *on).or_at(*at),
            UserStatement::Drop { name: (name, at) } => self.db.user((name, None), (Act::Drop, asker), Default::default()).or_at(*at),
            UserStatement::Owner { .. }
            | UserStatement::Members { .. }
            | UserStatement::Primary { .. }
            | UserStatement::Backup { .. }
            | UserStatement::RestorePoint { .. }
            | UserStatement::Rescan { .. }
            | UserStatement::CreateCopy { .. }
            | UserStatement::DropCopy { .. }
            | UserStatement::RestoreRange { .. }
            | UserStatement::HandRange { .. } => Ok(()),
        }
    }

    /// ALTER USER `name` CREATE ROLE, or NO CREATE ROLE unless `allowed`,
    /// asked by `asker`.
    fn role_creator(&self, asker: Asker<'_>, name: &str, allowed: bool) -> Result<()> {
        let given = Given { creator: Some(allowed), role: None };
        self.db.change(|st| {
            st.may_manage(asker, name, Act::Change)?;
            st.may_give(asker, name, given)?;
            st.define_creator(name, allowed)
        })
    }

    /// ALTER DATABASE `stmt`, by the owner, or of REPLICATION by a holder of
    /// REPLICATION_ADMIN.
    fn database_statement(&self, stmt: &UserStatement) -> Result<Completion> {
        match stmt {
            UserStatement::Owner { name: (name, at) } => self.set_owner(name).or_at(*at)?,
            UserStatement::Members { members: (members, at) } => self.reconfigure(members).or_at(*at)?,
            UserStatement::Primary { member: (member, at) } => self.hand_over(*member).or_at(*at)?,
            // Run by `managed_statement` and `backup_statement`.
            UserStatement::Create { .. }
            | UserStatement::SignIn { .. }
            | UserStatement::Properties { .. }
            | UserStatement::Cutoff { .. }
            | UserStatement::Alter { .. }
            | UserStatement::RoleCreator { .. }
            | UserStatement::Protected { .. }
            | UserStatement::StatementLog { .. }
            | UserStatement::Drop { .. }
            | UserStatement::Backup { .. }
            | UserStatement::RestorePoint { .. }
            | UserStatement::Rescan { .. }
            | UserStatement::CreateCopy { .. }
            | UserStatement::DropCopy { .. }
            | UserStatement::RestoreRange { .. }
            | UserStatement::HandRange { .. } => {}
        }
        Ok(Completion::Success)
    }
}

/// The user `stmt` names, where it is written, and what is done to it, if
/// it is CREATE, ALTER or DROP USER.
fn target(stmt: &UserStatement) -> Option<(&(String, usize), Act)> {
    match stmt {
        UserStatement::Create { name, .. } => Some((name, Act::Create)),
        UserStatement::SignIn { name, .. }
        | UserStatement::Properties { name, .. }
        | UserStatement::Cutoff { name, .. }
        | UserStatement::Alter { name, .. }
        | UserStatement::RoleCreator { name, .. }
        | UserStatement::Protected { name, .. }
        | UserStatement::StatementLog { name, .. } => Some((name, Act::Change)),
        UserStatement::Drop { name } => Some((name, Act::Drop)),
        UserStatement::Owner { .. }
        | UserStatement::Members { .. }
        | UserStatement::Primary { .. }
        | UserStatement::Backup { .. }
        | UserStatement::RestorePoint { .. }
        | UserStatement::Rescan { .. }
        | UserStatement::CreateCopy { .. }
        | UserStatement::DropCopy { .. }
        | UserStatement::RestoreRange { .. }
        | UserStatement::HandRange { .. } => None,
    }
}
