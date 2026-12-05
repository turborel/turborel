//! \[EXTENSION\] The settings of a database whose files are kept in an
//! object store (RULES.md D1530, D1535, D1542). They name the store, bound
//! the local cache of what is read from it, and say how long a checkpoint
//! is kept for a copy to branch from or a read as of a log position.

use super::builtin::{at_least, count, defined, text, whole};
use super::{Definition, Effect, Key, Kind, SeenBy};

/// STORAGE.STORE, at its key's place after the limits' settings.
pub const STORAGE_STORE: Key = Key(100);
/// STORAGE.CACHE_BYTES.
pub const STORAGE_CACHE_BYTES: Key = Key(101);
/// STORAGE.RETAIN_SECONDS.
pub const STORAGE_RETAIN_SECONDS: Key = Key(102);

/// \[EXTENSION\] The longest location STORAGE.STORE holds, that of a
/// backup target's (RULES.md D166).
const MAX_LOCATION: usize = super::backup::MAX_LOCATION;

/// The least cache, one chunk of a file, which a read must hold at once.
const LEAST_CACHE: i128 = 1 << 16_i32;

/// The largest whole number a count setting holds.
const MOST: i128 = 9_223_372_036_854_775_807;

/// Read as the database is opened.
const AT_START: (bool, Effect) = (false, Effect::Start);

/// A database's setting, from the next statement.
const DATABASE: (bool, Effect) = (false, Effect::Statement);

/// The settings of the store, in the order of their keys.
pub(super) fn definitions() -> [Definition; 3] {
    [
        // [EXTENSION] It names where the database's files are (RULES.md D3520).
        Definition {
            seen_by: SeenBy::Owner,
            ..defined(
                ("STORAGE.STORE", Kind::Text { max: MAX_LOCATION }, text("")),
                AT_START,
                "The backup target whose location keeps the database's files as immutable objects, its log, catalog and data file among them, with only a cache of them and the files never synced kept locally; empty, the default, keeps them in the database's directory.",
            )
        },
        defined(
            ("STORAGE.CACHE_BYTES", at_least(LEAST_CACHE), count(crate::db::POOL_BYTES)),
            DATABASE,
            "The bytes of the local cache of what is read from STORAGE.STORE and written but not yet synced, reserved of MEMORY.BUDGET_BYTES; past it, unsynced writes are put early and the least used reads let go, and a change moves the bound at once.",
        ),
        defined(
            ("STORAGE.RETAIN_SECONDS", Kind::Integer { min: 0, max: MOST }, whole(0)),
            DATABASE,
            "The seconds each checkpoint of a database on STORAGE.STORE is kept, with the log after it, so a copy may branch from any point since and a file be read as of it; zero keeps the newest checkpoint alone, and those copies branched from.",
        ),
    ]
}
