//! \[DESIGN\] The settings an operator bounds a database's changes by
//! (RULES.md D1480, D1481). STORAGE.MAX_BYTES caps the bytes its files hold
//! on disk, and is the node's, as each node's disk is its own.
//! DATABASE.READ_ONLY refuses every change while it is ON, and is the
//! database's, logged and replayed, so every member of a group of replicas
//! holds it alike.

use super::builtin::{DATABASE, at_least, defined, text, whole};
use super::{Definition, Key, Kind, OFF, SWITCHES};

/// STORAGE.MAX_BYTES, at its key's place after the debugger's.
pub const STORAGE_MAX_BYTES: Key = Key(98);

/// DATABASE.READ_ONLY, after STORAGE.MAX_BYTES.
pub const DATABASE_READ_ONLY: Key = Key(99);

/// The settings of the operator's bounds, in the order of their keys.
pub(super) fn definitions() -> [Definition; 2] {
    [
        Definition {
            node: true,
            ..defined(
                ("STORAGE.MAX_BYTES", at_least(0), whole(0)),
                DATABASE,
                "The most bytes the database's files may hold on disk, its data, log, catalog, side, spill and staged files, past which a change is refused with SQLSTATE 53100 while reads go on. The room its checkpoints need is kept within it. Each member of a group of replicas tells the others its room, and the primary refuses a change any member has no room for. Zero means no limit. A change holds at once, and SIGHUP takes it again from the configuration file.",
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
