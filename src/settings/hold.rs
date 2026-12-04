//! \[DESIGN\] The operator's hold on a database (RULES.md D2485, D2486).
//! DATABASE.HOLD is the node's, set as the node starts and from its
//! configuration file again on SIGHUP, and never by SQL, so the owner it
//! holds cannot lift it (`HOST_ONLY`). READ_ONLY holds
//! the database read only over the owner's own DATABASE.READ_ONLY, and
//! REFUSED does that and turns away its clients' logins with SQLSTATE
//! 08T01, told DATABASE.HOLD_MESSAGE. Each is the node's, so each member of
//! a group of replicas holds what its own operator set. BACKUP.TARGETS,
//! the operator's bound on where backups go, is set and taken alike
//! (`targets.rs`).

mod targets;

use super::builtin::{DATABASE, defined, text};
use super::{Definition, Key, Kind, OFF};
pub use targets::{BACKUP_TARGETS, TARGET_SEPARATOR};

/// DATABASE.HOLD, after the spreading of parts' settings.
pub const DATABASE_HOLD: Key = Key(106);

/// DATABASE.HOLD_MESSAGE, after DATABASE.HOLD.
pub const DATABASE_HOLD_MESSAGE: Key = Key(107);

/// The word of DATABASE.HOLD that holds the database read only.
pub const HOLD_READ_ONLY: &str = "READ_ONLY";

/// The word of DATABASE.HOLD that holds it read only and refuses its
/// clients' logins.
pub const HOLD_REFUSED: &str = "REFUSED";

/// The words of DATABASE.HOLD, none held first.
const HOLDS: &[&str] = &[OFF, HOLD_READ_ONLY, HOLD_REFUSED];

/// \[DESIGN\] The longest message a hold tells, a few lines for a person
/// to read.
const HOLD_MESSAGE_LENGTH: usize = 1024;

/// Whether `name` is a setting of the hold, in any case. A replica sets
/// them before it opens, as it serves its clients as a backup too.
pub fn is_hold(name: &str) -> bool {
    ["DATABASE.HOLD", "DATABASE.HOLD_MESSAGE"].iter().any(|h| h.eq_ignore_ascii_case(name.trim()))
}

/// \[DESIGN\] Whether `name` is set after the other settings given with it,
/// as DATABASE.HOLD is, after its message, so no client is refused
/// without the message (RULES.md D2489). Settings given together are put
/// in order by it, and those put back to their defaults in the reverse.
pub fn set_last(name: &str) -> bool {
    name.trim().eq_ignore_ascii_case("DATABASE.HOLD")
}

/// The settings of the operator's hold, then of the targets allowed, in
/// the order of their keys.
pub(super) fn definitions() -> [Definition; 3] {
    [
        Definition {
            node: true,
            ..defined(
                ("DATABASE.HOLD", Kind::Choice(HOLDS), text(OFF)),
                DATABASE,
                "The node operator's hold on the database. READ_ONLY refuses every change with SQLSTATE 25006 whatever DATABASE.READ_ONLY says. REFUSED does that too, and refuses each client's login and ends each session at its next request with SQLSTATE 08T01, not to be retried, but a user's granted BACKUP. OFF holds nothing. It is given by --set or the configuration file, never by SQL, holds at once, and SIGHUP takes it again from the file.",
            )
        },
        Definition {
            node: true,
            ..defined(
                ("DATABASE.HOLD_MESSAGE", Kind::Text { max: HOLD_MESSAGE_LENGTH }, text("")),
                DATABASE,
                "What a client refused by DATABASE.HOLD REFUSED is told, as the operator wrote it, as why and what to do. Empty tells that the database is held. It is set before DATABASE.HOLD, as the program starts and on SIGHUP, and a program setting both sets it first too, so no client is refused without it.",
            )
        },
        targets::definition(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D2489. DATABASE.HOLD alone is set last,
    /// in any case and with its ends trimmed, and its message and every
    /// other setting before it.
    #[test]
    fn the_hold_alone_is_set_last() {
        assert!(set_last(" database.Hold "));
        assert!(!set_last("DATABASE.HOLD_MESSAGE") && !set_last("DATABASE.READ_ONLY") && !set_last("SERVER.PORT"));
    }
}
