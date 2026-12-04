//! \[EXTENSION\] A user's default role, the role its sessions start with
//! (RULES.md D2600 to D2604). The standard begins every SQL-session with no
//! SQL-session role name [ISO/IEC 9075-2:2023 §4.45.2], so a role granted
//! to a user brings it nothing until SET ROLE names it [§4.42.3]. A user
//! may have a role its sessions begin with instead, as if SET ROLE had
//! named it first [§19.3 GR3]. SET ROLE changes it within the session, and
//! SET ROLE NONE removes it [§19.3 GR4].
//!
//! It is a definition, kept with the user, made outside any transaction,
//! logged as a record of its own kind, USER_ROLE, of the user's name and
//! the role's, or in the user's record where the statement gives the user
//! more (RULES.md D2793, D2796), and kept by a checkpoint at its image's
//! end. So it is
//! replayed, reaches every replica, and is in every backup, as the users
//! are. A user dropped loses it.
//!
//! The role named must be a role as it is set. A session begins with it
//! only where it is a role granted to the user or to PUBLIC then, as SET
//! ROLE asks [§19.3 GR3c]. One revoked or dropped since is passed over and
//! the session begins with no role, so no revocation keeps a user from
//! signing in. It is not passed over in silence. The database tells its
//! diagnostics (`Event::RolePassedOver`), and a server tells its client a
//! warning, SQLSTATE 01T03, as it signs in. The name stays with the user,
//! and shown, until it is changed. A session begun keeps its role when the
//! user's default changes.

use std::sync::Arc;

use super::{Act, Asker, Given, RoleMade, UserMade, Users, refused};
use crate::ast::{DefaultRole, UserLimit};
use crate::bytes::{Put, Reader, count_of};
use crate::db::{Database, Session, State};
use crate::diagnostics::Event;
use crate::error::{At, Result};
use crate::log::record::Change;

/// \[EXTENSION\] What a statement of users does to a user's default role
/// (RULES.md D2600).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RoleChange<'a> {
    /// No `<default role>` is written, so the role stays as it is.
    Kept,
    /// DEFAULT ROLE, of the role named, or NO DEFAULT ROLE, of none.
    To(Option<&'a str>),
}

impl<'a> RoleChange<'a> {
    /// The role a user created takes, none if none is written.
    pub(super) fn role(self) -> Option<&'a str> {
        match self {
            RoleChange::Kept => None,
            RoleChange::To(role) => role,
        }
    }

    /// What a user's record does to its default role, as this says.
    fn made(self) -> RoleMade {
        match self {
            RoleChange::Kept => RoleMade::Kept,
            RoleChange::To(Some(role)) => RoleMade::To(role.to_owned()),
            RoleChange::To(None) => RoleMade::Taken,
        }
    }
}

/// Writes the user `name` and its default role, as whether it has one and
/// the role's name, as the log keeps them.
pub(crate) fn put_default_role(out: &mut Vec<u8>, name: &str, role: Option<&str>) {
    out.put_str(name);
    out.put_u8(u8::from(role.is_some()));
    out.put_str(role.unwrap_or_default());
}

/// The record `put_default_role` wrote.
///
/// # Errors
///
/// SQLCODE -916 if the bytes end too soon.
pub(crate) fn default_role_change(r: &mut Reader<'_>) -> Result<Change> {
    let name = r.str()?;
    let set = r.u8()? != 0;
    let role = r.str()?;
    Ok(Change::UserRole { name, role: set.then_some(role) })
}

/// Writes each user's default role, as a checkpoint's image keeps them at
/// its end. That is their count, then each user's name and its role's.
pub(crate) fn put_default_roles(out: &mut Vec<u8>, roles: &[(String, String)]) {
    out.put_u32(count_of(roles.len()));
    for (user, role) in roles {
        out.put_str(user);
        out.put_str(role);
    }
}

/// The default roles `put_default_roles` wrote, or none of an older image
/// that ends before them (RULES.md D2602).
///
/// # Errors
///
/// SQLCODE -916 if the bytes end too soon.
pub(crate) fn default_roles(r: &mut Reader<'_>) -> Result<Vec<(String, String)>> {
    if r.at_end() {
        return Ok(Vec::new());
    }
    (0..r.u32()?).map(|_| Ok((r.str()?, r.str()?))).collect()
}

impl Users {
    /// The default role of the user `name`, if it has one.
    pub(crate) fn default_role(&self, name: &str) -> Option<&str> {
        self.default_roles.get(name).map(String::as_str)
    }

    /// The users with a default role, and their roles, in order of name.
    pub(crate) fn all_default_roles(&self) -> impl Iterator<Item = (&String, &String)> {
        self.default_roles.iter()
    }

    /// Sets the default role of `name`, or takes it away for none, as a
    /// log record or a checkpoint says. The record was checked when it was
    /// made.
    pub(crate) fn replay_default_role(&mut self, name: &str, role: Option<&str>) {
        let all = Arc::make_mut(&mut self.default_roles);
        match role {
            Some(role) => all.insert(name.to_owned(), role.to_owned()),
            None => all.remove(name),
        };
    }
}

impl State {
    /// Checks that `role` is a role, to be the default role of the user
    /// `user`.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if it is not.
    pub(super) fn known_role(&self, user: &str, role: &str) -> Result<()> {
        if self.catalog.roles().is_role(role) {
            return Ok(());
        }
        Err(refused(&format!("RULES.md D2601: there is no role {role} to be the default role of {user}")))
    }

    /// Sets the default role of the user `name` to `role`, or takes it away
    /// for none, and logs it.
    pub(super) fn define_default_role(&mut self, name: &str, role: Option<&str>) -> Result<()> {
        if !self.users.exists(name) {
            return Err(refused(&format!("there is no user {name}")));
        }
        if let Some(role) = role {
            self.known_role(name, role)?;
        }
        self.users.replay_default_role(name, role);
        self.log_definition(None, Change::UserRole { name: name.to_owned(), role: role.map(str::to_owned) })
    }
}

impl Database {
    /// \[EXTENSION\] Sets the default role of the user `name` to `role`, or
    /// takes it away for none (RULES.md D2601). Each session of the user
    /// begun from then on starts with it as its current role, where it is
    /// granted to the user or to PUBLIC. A session begun before keeps the
    /// role it has.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if there is no such user, or `role` is no role; any
    /// error of the log.
    pub fn set_default_role(&self, name: &str, role: Option<&str>) -> Result<()> {
        self.change(|st| st.define_default_role(name, role))
    }

    /// \[EXTENSION\] The default role of the user `name`, none if it has
    /// none or is no user (RULES.md D2601).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn default_role(&self, name: &str) -> Result<Option<String>> {
        Ok(self.snapshot()?.users.default_role(name).map(str::to_owned))
    }

    /// \[EXTENSION\] The default role of the user `name` that a session of
    /// it begun now passes over, as no role granted to it or to PUBLIC
    /// (RULES.md D2604); none if it has no default role, or one it holds.
    /// So a server warns its client as it signs in.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn default_role_passed_over(&self, name: &str) -> Result<Option<String>> {
        let st = self.snapshot()?;
        let passed = st.users.default_role(name).filter(|role| !crate::db::roles::granted_to(st.catalog.roles(), name, role));
        Ok(passed.map(str::to_owned))
    }

    /// \[EXTENSION\] Sets the limits of the user `name` that `changes`
    /// names, as ALTER USER does, the others as they are, and its default
    /// role as `role` says, in one record of the user with its verifier as
    /// it is (RULES.md D1485, D2601, D2796). The role is checked before
    /// anything is logged.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if there is no such user, or the role is no role; -104
    /// if `asker` may not change the user or give it the role (RULES.md
    /// D2743, D2745); any error of the log.
    pub(super) fn change_user_properties(&self, asker: Asker<'_>, name: &str, changes: &[UserLimit], role: RoleChange<'_>) -> Result<()> {
        self.change(|st| {
            st.may_manage(asker, name, Act::Change)?;
            if let Some(named) = role.role() {
                st.known_role(name, named)?;
            }
            st.may_give(asker, name, Given { creator: None, role: role.role() })?;
            // So a log cut after it, by a crash or a view change, never
            // holds the limits changed and not the role, or the other way.
            let limits = (!changes.is_empty()).then(|| st.users.limits_of(name).with(changes));
            let made = UserMade { limits, role: role.made(), ..UserMade::default() };
            if made == UserMade::default() {
                return Ok(());
            }
            let verifier = st.users.verifiers.get(name).cloned();
            st.define_user(name, verifier.as_deref(), (Act::Change, made))
        })
    }
}

impl Session {
    /// What the `<default role>` `written` of a statement of the user
    /// `user` does to its default role. A role's name that is no role's is
    /// refused where it is written.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if the role named is no role; -910 if the database is
    /// closed.
    pub(super) fn default_role_named<'r>(&self, user: &str, written: Option<&'r DefaultRole>) -> Result<RoleChange<'r>> {
        let Some((role, at)) = written else { return Ok(RoleChange::Kept) };
        if let Some(role) = role {
            self.db.snapshot()?.known_role(user, role).or_at(*at)?;
        }
        Ok(RoleChange::To(role.as_deref()))
    }

    /// \[EXTENSION\] (RULES.md D2603) Sets the current role of a session
    /// just begun to its user's default role, as SET ROLE of it would,
    /// where that is a role granted to the user or to PUBLIC now
    /// [ISO/IEC 9075-2:2023 §19.3 GR3c]. Else the session begins with no
    /// role, as the standard's does [§4.45.2], and the diagnostics are told
    /// (RULES.md D2604). A session of no user's identifier, or of a
    /// database it cannot read, begins with none too.
    pub(in crate::db) fn start_role(&self) {
        let Ok(st) = self.db.snapshot() else { return };
        let user = self.user_identifier.borrow().clone();
        let Some(role) = st.users.default_role(&user) else { return };
        if !crate::db::roles::granted_to(st.catalog.roles(), &user, role) {
            self.db.emit(&Event::RolePassedOver { user, role: role.to_owned() });
            return;
        }
        self.role.replace(Some(role.to_owned()));
        self.stop.ask_as(self.authorization());
    }
}
