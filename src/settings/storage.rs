//! \[EXTENSION\] The settings of a database whose files are kept in an
//! object store (RULES.md D1530, D1535, D1542). They name the store, bound
//! the local cache of what is read from it, and say how long a checkpoint
//! is kept for a copy to branch from or a read as of a log position.
//! STORAGE.FENCE_CHECK_MS says how often an opener looks whether another
//! claimed its space since (RULES.md D3540).

use super::builtin::{at_least, count, defined, text, whole};
use super::{Definition, Effect, Key, Kind, SeenBy};

/// STORAGE.STORE, at its key's place after the limits' settings.
pub const STORAGE_STORE: Key = Key(100);
/// STORAGE.CACHE_BYTES.
pub const STORAGE_CACHE_BYTES: Key = Key(101);
/// STORAGE.RETAIN_SECONDS.
pub const STORAGE_RETAIN_SECONDS: Key = Key(102);
/// STORAGE.FENCE_CHECK_MS, after USERS.PINNED.
pub const STORAGE_FENCE_CHECK_MS: Key = Key(113);

/// \[DESIGN\] The default of STORAGE.FENCE_CHECK_MS, a second (RULES.md
/// D3540). The period bounds how long an opener that commits nothing may
/// serve reads after another claimed its space, and costs one listing of
/// the space's manifests each period. At a second that is 86,400 listings
/// a day, a small part of what an object store serves a prefix, while a
/// client moving to the newer opener connects and logs in within about the
/// same time, so few stale reads are served past it. A shorter period buys
/// little at a cost growing as its inverse.
const FENCE_CHECK_MS: i128 = 1_000;

/// The least period of the fence check, a millisecond.
const LEAST_FENCE_CHECK: i128 = 1;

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

/// \[EXTENSION\] The period of the fence check, at its key's place
/// (RULES.md D3540).
pub(super) fn fence_check() -> Definition {
    defined(
        ("STORAGE.FENCE_CHECK_MS", Kind::Integer { min: LEAST_FENCE_CHECK, max: MOST }, whole(FENCE_CHECK_MS)),
        DATABASE,
        "The milliseconds between two looks of a database on STORAGE.STORE at its space's newest manifest, by which an opener that commits nothing learns that a newer opener claimed the space, and from then on refuses every statement with SQLSTATE TBS01. A change holds from the next look.",
    )
}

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
