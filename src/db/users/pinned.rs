//! \[EXTENSION\] The users the node pins, whose sign-in and protection no
//! SQL statement changes (RULES.md D3380 to D3385). The node's
//! USERS.PINNED names them (`settings/limits/pinned.rs`), so the operator
//! of the node decides, and the database's owner neither lifts it nor is
//! spared it. Of a user it names, ALTER USER of its password, its sign-in
//! or its certificate cutoff, ALTER USER ... NOT PROTECTED and DROP USER
//! are each refused with a SQLSTATE of its own, whoever runs them. Its
//! roles, privileges and limits change as before, so the owner keeps the
//! say over what the user may do, not over who it is.
//!
//! The setting is read as each statement is checked, so a change holds at
//! once. A name it gives that no user has is read as nothing until a user
//! of that name is made, and the user is pinned from then on. The host
//! program's API manages users unrestricted (RULES.md D43), so it is the
//! repair a node's operator has, as with the owner's password lost.

use crate::ast::UserStatement;
use crate::db::State;
use crate::error::{At, Code, Result, SqlError, SqlState};
use crate::settings::{USERS_PINNED, column_names};

/// What a statement would change of a user the node pins, each refused
/// with a SQLSTATE of its own (RULES.md D3383).
#[derive(Debug, Clone, Copy)]
enum Pinned {
    /// Its password, its sign-in or its certificate cutoff.
    SignIn,
    /// Its protection, taken away.
    Protection,
    /// The user itself, dropped.
    Dropped,
}

impl State {
    /// \[EXTENSION\] Whether the node's USERS.PINNED names the user `name`,
    /// which exists (RULES.md D3381, D3384). USERS shows it as PINNED
    /// (RULES.md D3523).
    pub(crate) fn pinned(&self, name: &str) -> bool {
        self.users.exists(name) && pinned_names(self.settings.word(USERS_PINNED)).unwrap_or_default().iter().any(|p| p == name)
    }

    /// \[EXTENSION\] Checks that `stmt` changes nothing USERS.PINNED keeps
    /// of the user it names, whoever runs it, the owner too (RULES.md
    /// D3382).
    ///
    /// # Errors
    ///
    /// SQLCODE -104, SQLSTATE 42T03 of a password, a sign-in or a
    /// certificate cutoff, 42T04 of NOT PROTECTED and 42T05 of DROP USER,
    /// of a user pinned.
    pub(super) fn may_change_pinned(&self, stmt: &UserStatement) -> Result<()> {
        let Some(((name, at), what)) = pinned_change(stmt) else { return Ok(()) };
        if !self.pinned(name) {
            return Ok(());
        }
        let (state, why) = match what {
            Pinned::SignIn => (SqlState::PINNED_SIGN_IN, "its password, its sign-in and its certificate cutoff are kept"),
            Pinned::Protection => (SqlState::PINNED_PROTECTION, "it stays protected"),
            Pinned::Dropped => (SqlState::PINNED_USER_DROPPED, "it is not dropped"),
        };
        let msg = format!("[EXTENSION] RULES.md D3382: the node's USERS.PINNED pins the user {name}, so {why}");
        Err(SqlError::new(Code::Privilege, msg).with_state(state)).or_at(*at)
    }
}

/// \[EXTENSION\] The names of the users `list`, a value of USERS.PINNED,
/// pins, or none if it is malformed (RULES.md D3381). Each is an
/// `<identifier>` as SQL reads one, by commas, a regular one upper case and
/// a delimited one as written [ISO/IEC 9075:1992 §5.2 SR10, SR13, SR14].
fn pinned_names(list: &str) -> Option<Vec<String>> {
    column_names(list)
}

/// The user `stmt` names and what it would change that USERS.PINNED keeps,
/// if it is such a statement. ALTER USER ... PROTECTED keeps what is kept.
fn pinned_change(stmt: &UserStatement) -> Option<(&(String, usize), Pinned)> {
    match stmt {
        UserStatement::SignIn { name, .. } | UserStatement::Alter { name, .. } | UserStatement::Cutoff { name, .. } => {
            Some((name, Pinned::SignIn))
        }
        UserStatement::Protected { name, protected } => (!protected).then_some((name, Pinned::Protection)),
        UserStatement::Drop { name } => Some((name, Pinned::Dropped)),
        UserStatement::Create { .. }
        | UserStatement::Properties { .. }
        | UserStatement::RoleCreator { .. }
        | UserStatement::StatementLog { .. }
        | UserStatement::Owner { .. }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D3381. A list's names are read as SQL
    /// reads identifiers, a regular one upper case, a delimited one as
    /// written with a doubled quote one quote and a comma in it no
    /// separator, and empty pins none. A list with an empty name, or a word
    /// after a delimited name, is malformed.
    #[test]
    fn the_pinned_names_are_read_as_sql_reads_identifiers() {
        assert_eq!(pinned_names(" svc , \"Ops, \"\"night\"\"\" ").unwrap(), ["SVC", "Ops, \"night\""]);
        assert_eq!(pinned_names("").unwrap(), Vec::<String>::new());
        assert_eq!(pinned_names("SVC,,OPS"), None);
        assert_eq!(pinned_names("\"svc\" ops"), None);
    }
}
