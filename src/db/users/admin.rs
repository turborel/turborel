//! \[EXTENSION\] Users managed by a holder of USER_ADMIN, the predefined
//! role the owner grants (RULES.md D2740 to D2749). A holder is a user to
//! whom the role is granted, read from the role authorizations at each
//! statement, so a revocation takes the power from its next statement
//! (RULES.md D2742). A holder manages each user but the owner, the holders
//! and itself (RULES.md D2743), and those beyond its reach for what they
//! hold or the owner's protection (`users/reach.rs`, RULES.md D3060 to
//! D3062). Each check of a user statement is made in
//! the same change of the definitions as the statement's act, so a revoke
//! committed before the change refuses it and one after finds it made.

use super::{Act, refused};
use crate::catalog::{OPERATOR, REPLICATION_ADMIN, delegated, predefined};
use crate::db::roles::granted_to;
use crate::db::{Database, State};
use crate::error::{Code, Result, SqlError, SqlState};

/// Who asks for a change of a user. The host program's API is
/// unrestricted (RULES.md D43). A session's user is the owner, a holder of
/// USER_ADMIN, or refused.
#[derive(Clone, Copy)]
pub(in crate::db) enum Asker<'a> {
    /// The host program's API.
    Api,
    /// The SQL-session user identifier of a session's statement.
    Session(&'a str),
}

/// What a holder gives a user it manages beside its act, which the owner
/// gives unchecked (RULES.md D2745).
#[derive(Clone, Copy, Default)]
pub(in crate::db) struct Given<'a> {
    /// The right to create roles, given or taken away.
    pub(in crate::db) creator: Option<bool>,
    /// The default role set, if one is.
    pub(in crate::db) role: Option<&'a str>,
}

/// The refusal of a user a holder does not manage (SQLCODE -104, SQLSTATE
/// 42T01, RULES.md D2748).
pub(in crate::db) fn not_managed(message: &str) -> SqlError {
    SqlError::new(Code::Privilege, format!("[EXTENSION] {message}")).with_state(SqlState::USER_NOT_MANAGED)
}

impl State {
    /// \[EXTENSION\] Whether `name` is a user holding USER_ADMIN (RULES.md
    /// D2742).
    pub(crate) fn user_admin(&self, name: &str) -> bool {
        self.users.exists(name) && self.catalog.roles().holds_user_admin(name)
    }

    /// \[EXTENSION\] Why the holder `by` does not manage `target`, if it
    /// does not: it is the owner, itself, a holder, or a holder of OPERATOR
    /// or REPLICATION_ADMIN (RULES.md D2743, D3005, D3010).
    pub(super) fn unmanaged(&self, by: &str, target: &str) -> Option<&'static str> {
        if self.users.owner() == Some(target) {
            Some("the database's owner")
        } else if by == target {
            Some("the holder itself")
        } else if self.catalog.roles().holds_user_admin(target) {
            Some("a holder of USER_ADMIN")
        } else if self.catalog.roles().holds_predefined(OPERATOR, target) {
            // [EXTENSION] A holder would otherwise sign in as the operator
            // and run what the owner alone grants (RULES.md D3005).
            Some("a holder of OPERATOR")
        } else if self.catalog.roles().holds_predefined(REPLICATION_ADMIN, target) {
            // [EXTENSION] Nor would it sign in as one that changes the
            // group's members (RULES.md D3010).
            Some("a holder of REPLICATION_ADMIN")
        } else {
            None
        }
    }

    /// \[EXTENSION\] Whether `by` is the owner, or a holder of USER_ADMIN
    /// that manages the user `target` (RULES.md D2743) and reaches it
    /// (RULES.md D3060), so it sees the user's rows and ends its
    /// connections (RULES.md D2746, D2747, D3065).
    pub(crate) fn manages(&self, by: &str, target: &str) -> bool {
        let holder = self.user_admin(by) && self.unmanaged(by, target).is_none();
        self.users.owner() == Some(by) || (holder && self.beyond_reach(by, target).is_none())
    }

    /// \[EXTENSION\] Checks that `asker` may run a user statement at all, as
    /// the owner or a holder of USER_ADMIN. The API may.
    ///
    /// # Errors
    ///
    /// SQLCODE -104 if a session's user is neither, with SQLSTATE 42T01 if
    /// it holds OPERATOR, which does not permit it (RULES.md D3004).
    pub(in crate::db) fn manages_users(&self, asker: Asker<'_>) -> Result<()> {
        let Asker::Session(by) = asker else { return Ok(()) };
        if self.users.owner() == Some(by) || self.user_admin(by) {
            return Ok(());
        }
        if let Some(refused) = self.operator_refused(by, "user statement") {
            return Err(refused);
        }
        let why = format!("[EXTENSION] only the database's owner and a holder of USER_ADMIN run a user statement, and {by} is neither");
        Err(SqlError::new(Code::Privilege, why))
    }

    /// \[EXTENSION\] Checks that `asker` may do `act` to the user `target`
    /// (RULES.md D2743, D2744). The owner and the API may do anything. A
    /// holder may to a user it manages and reaches (RULES.md D3060), and
    /// creates only a user whose name is no authorization identifier the
    /// database knows yet.
    ///
    /// # Errors
    ///
    /// SQLCODE -104 if a session's user is neither the owner nor a holder;
    /// -104, SQLSTATE 42T01, if it is a holder that does not manage or
    /// reach `target`, or `target` is a name known already.
    pub(in crate::db) fn may_manage(&self, asker: Asker<'_>, target: &str, act: Act) -> Result<()> {
        self.manages_users(asker)?;
        let Asker::Session(by) = asker else { return Ok(()) };
        if self.users.owner() == Some(by) {
            return Ok(());
        }
        if let Some(who) = self.unmanaged(by, target) {
            return Err(not_managed(&format!(
                "RULES.md D2743: {by} holds USER_ADMIN, which manages every user but the owner, the holders and itself, and {target} is {who}"
            )));
        }
        if let Some(why) = self.beyond_reach(by, target) {
            return Err(not_managed(&why));
        }
        let fresh = !self.users.exists(target) && !self.catalog.roles().is_role(target);
        if act == Act::Create && fresh && self.known_identifier(target) {
            let why = format!(
                "RULES.md D2744: {target} is an authorization identifier the database knows already, which only its owner makes a user"
            );
            return Err(not_managed(&why));
        }
        Ok(())
    }

    /// \[EXTENSION\] Checks what `asker` gives the user `target` beside its
    /// act (RULES.md D2745). A holder gives the right to create roles only
    /// if it has it, and a default role only if it is granted to `target`
    /// or to PUBLIC and is not USER_ADMIN or OPERATOR.
    ///
    /// # Errors
    ///
    /// SQLCODE -104 if a holder gives a right it lacks, or USER_ADMIN or
    /// OPERATOR as a default role; -103 if the role is granted neither to `target` nor to
    /// PUBLIC.
    pub(in crate::db) fn may_give(&self, asker: Asker<'_>, target: &str, given: Given<'_>) -> Result<()> {
        let Asker::Session(by) = asker else { return Ok(()) };
        if self.users.owner() == Some(by) {
            return Ok(());
        }
        if given.creator == Some(true) && !self.users.creates_roles(by) {
            let why = format!("[EXTENSION] RULES.md D2745: {by} may not create roles, so it gives no user that right");
            return Err(SqlError::new(Code::Privilege, why));
        }
        let Some(role) = given.role else { return Ok(()) };
        if predefined(role) && !delegated(role) {
            let why = format!("[EXTENSION] RULES.md D2745, D3005: a holder of USER_ADMIN makes {role} no user's default role");
            return Err(SqlError::new(Code::Privilege, why));
        }
        if !granted_to(self.catalog.roles(), target, role) {
            return Err(refused(&format!(
                "RULES.md D2745: {role} is granted neither to {target} nor to PUBLIC, so a holder of USER_ADMIN makes it no default role of it"
            )));
        }
        Ok(())
    }
}

impl Database {
    /// \[EXTENSION\] Whether `name` is a user holding USER_ADMIN, the role
    /// the owner grants it to manage users (RULES.md D2742).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn holds_user_admin(&self, name: &str) -> Result<bool> {
        Ok(self.snapshot()?.user_admin(name))
    }
}
