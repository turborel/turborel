//! \[EXTENSION\] The checks of the predefined roles, USER_ADMIN, OPERATOR,
//! MONITOR and BACKUP, every database's, none stored (RULES.md D2740,
//! D3000 to D3009, D3350 to D3352). Their table is `catalog/roles.rs`,
//! `PREDEFINED`.
//!
//! Who grants one is checked as the statement runs, as the owner changes
//! outside any transaction (`Session::predefined_access`). The owner grants
//! and revokes each, and a holder of USER_ADMIN MONITOR and BACKUP for the
//! users it manages. The grant's form, to users alone and without the admin
//! option, is checked against the catalog as the grant is made and again
//! as it is replayed (`predefined_granted`).
//!
//! A holder of OPERATOR runs SET DATABASE of the operator's settings,
//! DATABASE.READ_ONLY among them, ALTER DATABASE REPLICATION PRIMARY TO
//! and CREATE and DROP DATABASE COPY, and is refused any other statement
//! of the owner's with SQLSTATE 42T01 (`Session::as_operator`). A setting
//! the host alone gives, as the hold, it is refused as the owner is
//! (RULES.md D3351). It holds the role while an authorization of it to it
//! stands, read at each statement, so a revoke takes the power from its
//! next statement.

use super::super::users::not_managed;
use super::super::{Session, State, rule};
use crate::ast::RoleStatement;
use crate::catalog::{OPERATOR, Roles, delegated, predefined};
use crate::error::{At, Code, Result, SqlError, SqlState};

/// \[EXTENSION\] The settings a holder of OPERATOR sets by SET DATABASE, a
/// node's operator's (RULES.md D3003). They bound the node's disk, memory,
/// files, threads and connections, the maintenance it runs and what it
/// tells, and the TLS its clients meet. None changes what the data is or
/// how it is kept. DATABASE.READ_ONLY, the group's switch that stops every
/// change, is the operator's too, as it stops what is kept and changes
/// none of it (RULES.md D3350).
pub const OPERATOR_SETTINGS: [&str; 23] = [
    "STORAGE.MAX_BYTES",
    "STORAGE.CACHE_BYTES",
    "STORAGE.POOL_BYTES",
    "STORAGE.SYSTEM_CACHE_BYTES",
    "MEMORY.BUDGET_BYTES",
    "FILES.MAX_OPEN",
    "EXECUTOR.WORKERS",
    "JOBS.POLICY",
    "DIAGNOSTICS.LEVEL",
    "DIAGNOSTICS.SLOW_STATEMENT_MS",
    "SERVER.WORKERS",
    "SERVER.MAX_CONNECTIONS",
    "SERVER.MAX_LOGINS",
    "SERVER.IDLE_TIMEOUT_MS",
    "SERVER.IDLE_IN_TRANSACTION_TIMEOUT_MS",
    "SERVER.LOGIN_TIMEOUT_MS",
    "SERVER.SHUTDOWN_TIMEOUT_MS",
    "SERVER.TLS_CERTIFICATE",
    "SERVER.TLS_KEY",
    "SERVER.TLS_CLIENT_CA",
    "SERVER.TLS_LEAST_VERSION",
    "SERVER.TLS_KEY_EXCHANGE",
    "DATABASE.READ_ONLY",
];

/// \[EXTENSION\] Whether `name` is one of the operator's settings, in any
/// case and with blanks around (RULES.md D3003).
pub fn operator_setting(name: &str) -> bool {
    OPERATOR_SETTINGS.iter().any(|s| s.eq_ignore_ascii_case(name.trim()))
}

impl State {
    /// \[EXTENSION\] Whether `name` is a user holding OPERATOR (RULES.md
    /// D3002, D3006).
    pub(crate) fn operator(&self, name: &str) -> bool {
        self.users.exists(name) && self.catalog.roles().holds_predefined(OPERATOR, name)
    }

    /// \[EXTENSION\] The refusal of `what`, a statement of the owner's the
    /// role OPERATOR does not permit, if `auth` holds the role (SQLCODE
    /// -104, SQLSTATE 42T01, RULES.md D3004). Each check of the owner's
    /// statements asks it, so a holder learns the role does not reach.
    pub(in crate::db) fn operator_refused(&self, auth: &str, what: &str) -> Option<SqlError> {
        let why = || format!("RULES.md D3004: {auth} holds OPERATOR, and this {what} is the database's owner's alone");
        self.operator(auth).then(|| not_managed(&why()))
    }
}

impl Session {
    /// \[EXTENSION\] RULES.md D2741, D3001. Checks that a GRANT or REVOKE of
    /// a predefined role, by the grantor it writes or omits, is the owner's,
    /// or of MONITOR or BACKUP a holder's of USER_ADMIN to users it manages.
    ///
    /// # Errors
    ///
    /// SQLCODE -104, SQLSTATE 0P000 of a GRANT as the standard refuses a
    /// grantor that does not administer the role [ISO/IEC 9075-2:2023 §12.5
    /// GR1], and -104 of a REVOKE [§12.7 AR1b], if the grantor may not.
    /// -104, SQLSTATE 42T01, if a holder of USER_ADMIN names a grantee it
    /// does not manage.
    pub(super) fn predefined_access(&self, st: &State, r: &RoleStatement) -> Result<()> {
        let (roles, grantor, grantees) = match r {
            RoleStatement::Grant { roles, grantor, grantees, .. } | RoleStatement::Revoke { roles, grantor, grantees, .. } => {
                (roles, *grantor, grantees)
            }
            RoleStatement::Create { .. } | RoleStatement::Drop { .. } => return Ok(()),
        };
        let Some((_, first)) = roles.iter().find(|(role, _)| predefined(role)) else { return Ok(()) };
        let a = self.grantor(st, grantor).or_at(*first)?;
        if st.users.owner() == Some(a.as_str()) {
            return Ok(());
        }
        for (role, at) in roles.iter().filter(|(role, _)| predefined(role)) {
            if !(delegated(role) && st.user_admin(&a)) {
                let msg =
                    format!("[EXTENSION] RULES.md D2741, D3001: only the database's owner grants and revokes {role}, and {a} is not it");
                let refused = SqlError::new(Code::Privilege, msg).or_at(*at);
                let grant = matches!(r, RoleStatement::Grant { .. });
                return Err(if grant { refused.with_state(SqlState::INVALID_ROLE_SPECIFICATION) } else { refused });
            }
            if let Some(user) = grantees.iter().flatten().find(|user| !st.grants_well_known_to(&a, user)) {
                let why = format!("RULES.md D3001: {a} grants and revokes {role} only for the users it manages, and not for {user}");
                return Err(not_managed(&why).or_at(*at));
            }
        }
        Ok(())
    }

    /// \[EXTENSION\] Checks that `what`, a statement of the database's owner
    /// (RULES.md D36, D43), may run. It runs outside a transaction, by the
    /// owner, or by a holder of OPERATOR if `operated`, a statement the role
    /// permits (RULES.md D3002, D3004).
    ///
    /// # Errors
    ///
    /// SQLCODE -917 in a transaction. -104, SQLSTATE 42T01, if a holder of
    /// OPERATOR runs one the role does not permit; -104 if the session's
    /// identifier is neither, or the database has no owner.
    pub(in crate::db) fn as_operator(&self, what: &str, operated: bool) -> Result<()> {
        if self.inner.borrow().tx.is_some() {
            return Err(SqlError::new(
                Code::TransactionState,
                format!("[EXTENSION] {what} runs outside a transaction: commit or roll back first"),
            ));
        }
        let (st, auth) = (self.db.snapshot()?, self.auth());
        if st.users.owner() == Some(auth.as_str()) {
            return Ok(());
        }
        if operated && st.operator(&auth) {
            return Ok(());
        }
        if let Some(refused) = st.operator_refused(&auth, what) {
            return Err(refused);
        }
        let msg = if operated {
            format!("[EXTENSION] only the database's owner, or a holder of OPERATOR, runs {what}, and {auth} is neither")
        } else {
            format!("[EXTENSION] only the database's owner runs {what}, and {auth} is not it")
        };
        Err(SqlError::new(Code::Privilege, msg))
    }
}

/// \[EXTENSION\] RULES.md D2741, D3001. That the predefined role `role` is
/// granted to users alone, so its holders are the users it is granted to,
/// and without the admin option, so none passes it on. Who granted it was
/// checked as the statement ran (`Session::predefined_access`).
///
/// # Errors
///
/// SQLCODE -103 if WITH ADMIN OPTION is written, or a grantee is PUBLIC or
/// a role.
pub(super) fn predefined_granted(role: &str, roles: &Roles, grantees: &[Option<String>], admin: bool) -> Result<()> {
    if admin {
        return Err(rule(format!("[EXTENSION] RULES.md D2741: {role} is granted without the admin option, so no holder passes it on")));
    }
    if grantees.iter().any(|g| g.as_deref().is_none_or(|name| roles.is_role(name))) {
        return Err(rule(format!("[EXTENSION] RULES.md D2741: {role} is granted to users alone, not to PUBLIC or a role")));
    }
    Ok(())
}
