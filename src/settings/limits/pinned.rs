//! \[EXTENSION\] USERS.PINNED, the node operator's list of users whose
//! sign-in and protection no SQL statement changes, the owner's among them
//! (RULES.md D3380, D3381). It is the node's, as BACKUP.TARGETS is, given
//! by `--set` or the configuration file and taken again on SIGHUP, and
//! never by SQL, so the owner it holds cannot lift it (`HOST_ONLY`). What
//! it refuses, and how its names are read, is `db/users/pinned.rs`'s.

use super::super::builtin::{DATABASE, defined, text};
use super::super::{Definition, Key, Kind};

/// USERS.PINNED, after STATEMENT_LOG.RETAIN_BYTES.
pub const USERS_PINNED: Key = Key(112);

/// \[DESIGN\] The most characters of the list, room for many users of the
/// longest name each.
const PINNED_LENGTH: usize = 65_536;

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
