//! \[EXTENSION\] USERS.PINNED, the node operator's list of users whose
//! sign-in and protection no SQL statement changes, the owner's among them
//! (RULES.md D3380, D3381). It is the node's, as BACKUP.TARGETS is, given
//! by `--set` or the configuration file and taken again on SIGHUP, and
//! never by SQL, so the owner it holds cannot lift it (`HOST_ONLY`). What
//! it refuses is `db/users/pinned.rs`'s.

use super::super::builtin::{DATABASE, defined, text};
use super::super::kind::column_names;
use super::super::{Definition, Key, Kind};

/// USERS.PINNED, after STATEMENT_LOG.RETAIN_BYTES.
pub const USERS_PINNED: Key = Key(112);

/// \[DESIGN\] The most characters of the list, room for many users of the
/// longest name each.
const PINNED_LENGTH: usize = 65_536;

/// \[EXTENSION\] The names of the users `list`, a value of USERS.PINNED,
/// pins, or none if it is malformed (RULES.md D3381). Each is an
/// `<identifier>` as SQL reads one, by commas, a regular one upper case and
/// a delimited one as written [ISO/IEC 9075:1992 §5.2 SR10, SR13, SR14].
pub fn pinned_users(list: &str) -> Option<Vec<String>> {
    column_names(list)
}

/// The setting of the users pinned, in the order of its key.
pub(in crate::settings) fn definitions() -> [Definition; 1] {
    [Definition {
        node: true,
        ..defined(
            ("USERS.PINNED", Kind::Text { max: PINNED_LENGTH }, text("")),
            DATABASE,
            "The users whose sign-in and protection no SQL statement changes, the owner's included, as names by commas, each as SQL writes it. ALTER USER of a user's password, sign-in or certificate cutoff is refused with SQLSTATE 42T03, NOT PROTECTED with 42T04 and DROP USER with 42T05, while its roles, privileges and limits change as before. A name no user's is ignored until the user is made. Empty pins none. It is given by --set or the configuration file, never by SQL, holds at once, and SIGHUP takes it again from the file.",
        )
    }]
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
        assert_eq!(pinned_users(" svc , \"Ops, \"\"night\"\"\" ").unwrap(), ["SVC", "Ops, \"night\""]);
        assert_eq!(pinned_users("").unwrap(), Vec::<String>::new());
        assert_eq!(pinned_users("SVC,,OPS"), None);
        assert_eq!(pinned_users("\"svc\" ops"), None);
    }
}
