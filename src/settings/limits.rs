//! \[DESIGN\] The settings an operator bounds a database's changes by
//! (RULES.md D1480, D1481). STORAGE.MAX_BYTES caps the bytes its files hold
//! on disk, and is the node's, as each node's disk is its own.
//! DATABASE.READ_ONLY refuses every change while it is ON, and is the
//! database's, logged and replayed, so every member of a group of replicas
//! holds it alike. STATEMENT_LOG.RETAIN_DAYS and STATEMENT_LOG.RETAIN_BYTES
//! bound the log of statements (`db/users/statement_log.rs`, RULES.md
//! D2986), and are the database's too, so every member removes the same
//! entries. USERS.PINNED, the node's, keeps the sign-in and protection of
//! the users it names out of every statement's reach (`limits/pinned.rs`).

mod pinned;

use super::builtin::{DATABASE, at_least, defined, text, whole};
use super::{Definition, Key, Kind, OFF, SWITCHES};
pub use pinned::USERS_PINNED;

/// STORAGE.MAX_BYTES, at its key's place after the debugger's.
pub const STORAGE_MAX_BYTES: Key = Key(98);

/// DATABASE.READ_ONLY, after STORAGE.MAX_BYTES.
pub const DATABASE_READ_ONLY: Key = Key(99);

/// STATEMENT_LOG.RETAIN_DAYS, after DATABASE.HOLD_MESSAGE.
pub const STATEMENT_LOG_RETAIN_DAYS: Key = Key(110);

/// STATEMENT_LOG.RETAIN_BYTES, after STATEMENT_LOG.RETAIN_DAYS.
pub const STATEMENT_LOG_RETAIN_BYTES: Key = Key(111);

/// \[DESIGN\] The days an entry of the log of statements is kept by
/// default, a month, as an audit is commonly read back (RULES.md D2986,
/// D3940). How long an audit is kept is the site's policy, so it is a
/// setting, and no measurement chooses its default.
const RETAIN_DAYS: i128 = 30;

/// \[DESIGN\] The bytes the log of statements holds by default, 16 MiB,
/// small beside a database's memory, as every entry is held in it
/// (RULES.md D2986, D3940). It is a sixty-fourth of the default
/// `MEMORY.BUDGET_BYTES`, below what the allocator holds apart, and some
/// hundred thousand statements of a hundred bytes. How much audit is kept
/// is the site's policy, so it is a setting.
const RETAIN_BYTES: i128 = 16 << 20;

/// The settings of the storage, the spreading of parts, the hold, the
/// memory, the log of statements and the users pinned, in the order of
/// their keys, after `definitions`'.
pub(super) fn later() -> impl Iterator<Item = Definition> {
    let storage = super::storage::definitions().into_iter().chain(super::spread::definitions());
    storage.chain(super::hold::definitions()).chain(super::memory::definitions()).chain(statement_log()).chain(pinned::definitions())
}

/// The bounds of the log of statements, the database's (RULES.md D2986).
fn statement_log() -> [Definition; 2] {
    [
        defined(
            ("STATEMENT_LOG.RETAIN_DAYS", at_least(0), whole(RETAIN_DAYS)),
            DATABASE,
            "The days an entry of a user's log of statements is kept after its statement ended, by the database's clock, before it is removed, oldest first. Zero means no bound by age. It is logged and kept, so every member of a group of replicas removes the same entries.",
        ),
        defined(
            ("STATEMENT_LOG.RETAIN_BYTES", at_least(0), whole(RETAIN_BYTES)),
            DATABASE,
            "The most bytes the entries of the users' logs of statements may hold, each its user's and its text's bytes and 41 more, past which the oldest are removed. Zero means no bound by size. It is logged and kept, so every member of a group of replicas removes the same entries.",
        ),
    ]
}

/// The settings of the operator's bounds, in the order of their keys.
pub(super) fn definitions() -> [Definition; 2] {
    [
        Definition {
            node: true,
            ..defined(
                ("STORAGE.MAX_BYTES", at_least(0), whole(0)),
                DATABASE,
                "The most bytes the database's files may hold on disk, every file in its directory, past which a change or a write growing a spill or staged file is refused with SQLSTATE 53100. Its checkpoints' room is kept within it, one due once the log and side files equal the room it leaves free. Each member of a group of replicas tells the others its room, and the primary refuses a change any member lacks room for. Zero means no limit. A change holds at once, and SIGHUP takes it again from the configuration file.",
            )
        },
        // The database's, so logged and held by every member (RULES.md D1483).
        Definition {
            node: false,
            ..defined(
                ("DATABASE.READ_ONLY", Kind::Choice(SWITCHES), text(OFF)),
                DATABASE,
                "Whether the database refuses every change of its data, its definitions, its users and its sequences, with SQLSTATE 25006, ON, while it serves reads, its settings are set and its checkpoints and maintenance go on; or takes them, OFF. The owner sets it, and a holder of OPERATOR. It is logged and kept, so it holds across a restart and on every member of a group of replicas, and each session sees SERVER_READ_ONLY YES while it is ON.",
            )
        },
    ]
}
