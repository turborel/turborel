//! \[EXTENSION\] A user the database's owner protects, which no holder of
//! USER_ADMIN reaches (RULES.md D3062 to D3064). ALTER USER ... PROTECTED
//! protects it and NOT PROTECTED protects it no more. Only the owner runs
//! either, and the host program's API, which manages users unrestricted
//! (RULES.md D43).
//!
//! It is a definition, kept with the user, made outside any transaction,
//! logged as a record of its own kind, USER_PROTECTED, of the user's name
//! and whether it is protected, and kept by a checkpoint at its image's
//! end. So it is replayed, reaches every replica, and is in every backup,
//! as the users are. A user dropped loses it.

use std::sync::Arc;

use super::{Act, Asker, Users, refused};
use crate::bytes::{Put, Reader, count_of};
use crate::db::{Database, Session, State};
use crate::diagnostics::Event;
use crate::error::{At, Code, Result, SqlError};
use crate::log::record::Change;

/// Writes the users protected, as a checkpoint's image keeps them at its
/// end. That is their count, then each user's name.
pub(crate) fn put_protected_users(out: &mut Vec<u8>, users: &[String]) {
    out.put_u32(count_of(users.len()));
    for user in users {
        out.put_str(user);
    }
}

/// The users `put_protected_users` wrote, or none of an older image that
/// ends before them (RULES.md D3063).
///
/// # Errors
///
/// SQLCODE -916 if the bytes end too soon.
pub(crate) fn protected_users(r: &mut Reader<'_>) -> Result<Vec<String>> {
    if r.at_end() {
        return Ok(Vec::new());
    }
    (0..r.u32()?).map(|_| r.str()).collect()
}

impl Users {
    /// Whether the owner protects the user `name` (RULES.md D3062).
    pub(crate) fn protected(&self, name: &str) -> bool {
        self.protected.contains(name)
    }

    /// The users protected, in order of name.
    pub(crate) fn all_protected(&self) -> impl Iterator<Item = &String> {
        self.protected.iter()
    }

    /// Protects `name`, or no more, as a log record or a checkpoint says.
    /// The record was checked when it was made.
    pub(crate) fn replay_protected(&mut self, name: &str, protected: bool) {
        let all = Arc::make_mut(&mut self.protected);
        if protected {
            all.insert(name.to_owned());
        } else {
            all.remove(name);
        }
    }
}

impl State {
    /// Protects the user `name`, or no more, and logs it.
    fn define_protected(&mut self, name: &str, protected: bool) -> Result<()> {
        if !self.users.exists(name) {
            return Err(refused(&format!("there is no user {name}")));
        }
        self.users.replay_protected(name, protected);
        self.log_definition(None, Change::UserProtected { name: name.to_owned(), protected })
    }

    /// \[EXTENSION\] Checks that `asker` may protect the user `target`, or
    /// protect it no more (RULES.md D3062). The owner and the API may. A
    /// holder of USER_ADMIN is refused a user out of its reach as any of
    /// its statements is, and any other user as only the owner's power.
    ///
    /// # Errors
    ///
    /// SQLCODE -104, SQLSTATE 42T01, of a holder and a user it does not
    /// manage; -104 of any other user but the owner.
    fn may_protect(&self, asker: Asker<'_>, target: &str) -> Result<()> {
        let Asker::Session(by) = asker else { return Ok(()) };
        if self.users.owner() == Some(by) {
            return Ok(());
        }
        if self.user_admin(by) {
            self.may_manage(asker, target, Act::Change)?;
        }
        let why = format!("[EXTENSION] RULES.md D3062: only the database's owner protects a user, and {by} is not it");
        Err(SqlError::new(Code::Privilege, why))
    }
}

impl Database {
    /// Protects the user `name`, or no more, as `asker` asks, checked and
    /// made in one change, and tells the diagnostics.
    fn protect(&self, asker: Asker<'_>, name: &str, protected: bool) -> Result<()> {
        self.change(|st| {
            st.may_protect(asker, name)?;
            st.define_protected(name, protected)
        })?;
        self.emit(&Event::UserChanged { name: name.to_owned(), dropped: false });
        Ok(())
    }

    /// \[EXTENSION\] Protects the user `name` from every holder of
    /// USER_ADMIN, or protects it no more, as `protected` says (RULES.md
    /// D3062). A holder then alters, drops and ends the connections of the
    /// user no more, nor sees its rows.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if there is no such user; any error of the log.
    pub fn set_protected(&self, name: &str, protected: bool) -> Result<()> {
        self.protect(Asker::Api, name, protected)
    }

    /// \[EXTENSION\] Whether the owner protects the user `name` from every
    /// holder of USER_ADMIN, false of a name no user's (RULES.md D3062).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn is_protected(&self, name: &str) -> Result<bool> {
        Ok(self.snapshot()?.users.protected(name))
    }
}

impl Session {
    /// ALTER USER ... PROTECTED or NOT PROTECTED of the user `name`, written
    /// at `at`, by the session's user.
    ///
    /// # Errors
    ///
    /// As `State::may_protect` and `Database::set_protected` say.
    pub(super) fn protect_user(&self, (name, at): (&str, usize), protected: bool) -> Result<()> {
        let me = self.auth().clone();
        self.db.protect(Asker::Session(&me), name, protected).or_at(at)
    }
}
