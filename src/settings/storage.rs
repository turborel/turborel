//! \[EXTENSION\] The settings of a database whose files are kept in an
//! object store (RULES.md D1530, D1535, D1542). They name the store, bound
//! the local cache of what is read from it, and say how long a checkpoint
//! is kept for a copy to branch from or a read as of a log position.
//! STORAGE.FENCE_CHECK_MS says how often an opener looks whether another
//! claimed its space since (RULES.md D3540). STORAGE.JOURNAL names a local
//! directory of journals that acknowledge the database's commits before
//! the store holds them, and STORAGE.JOURNAL_FLUSH_MS and
//! STORAGE.JOURNAL_BYTES when the store is brought up to them (RULES.md
//! D3592).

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
/// STORAGE.JOURNAL, after STORAGE.FENCE_CHECK_MS.
pub const STORAGE_JOURNAL: Key = Key(114);
/// STORAGE.JOURNAL_FLUSH_MS.
pub const STORAGE_JOURNAL_FLUSH_MS: Key = Key(115);
/// STORAGE.JOURNAL_BYTES.
pub const STORAGE_JOURNAL_BYTES: Key = Key(116);

/// \[EXTENSION\] The default of STORAGE.JOURNAL_FLUSH_MS, a second
/// (RULES.md D3592). A flush puts the chunks the period wrote and one
/// manifest, so its cost to the store is a manifest's put per period, and
/// a period with nothing to put puts none. Without the journal each commit
/// puts a manifest, so at a commit a millisecond a second's period puts a
/// thousandth of the manifests. The period also bounds how far the store
/// lags behind what was acknowledged, and what a claim replays, to a
/// second of writes, the same bound STORAGE.FENCE_CHECK_MS gives a fenced
/// opener's reads. A longer period saves at most one put a period, a
/// shrinking share of the puts of the chunks, while the lag grows with it.
const JOURNAL_FLUSH_MS: i128 = 1_000;

/// \[EXTENSION\] The default of STORAGE.JOURNAL_BYTES, a segment of the
/// journal's log, 64 MiB (RULES.md D3592). A flush lets go of the whole
/// segments before the point it covers, so a flush asked once the journal
/// holds a segment past the store keeps at most two, and a claim replays
/// at most one, read in well under a second from any local disk of 100
/// MB/s or more. A smaller bound lets go of no segment sooner.
const JOURNAL_BYTES: i128 = 64 << 20_i32;

/// The least bound of STORAGE.JOURNAL_BYTES, a chunk of a file.
const LEAST_JOURNAL_BYTES: i128 = 1 << 16_i32;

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

/// \[EXTENSION\] The settings of the store's journal, at their keys'
/// place (RULES.md D3592).
pub(super) fn journal() -> [Definition; 3] {
    [
        // [EXTENSION] It names a path of the node's (RULES.md D3520).
        Definition {
            seen_by: SeenBy::Owner,
            ..defined(
                ("STORAGE.JOURNAL", Kind::Text { max: MAX_LOCATION }, text("")),
                AT_START,
                "The local directory of the journals that acknowledge a commit of a database on STORAGE.STORE once it is synced there, before the store holds it, best a durable volume of its own; the store is brought up to them each STORAGE.JOURNAL_FLUSH_MS or STORAGE.JOURNAL_BYTES, and an opener without the journal is refused with SQLSTATE TBS02. Empty, the default, acknowledges a commit once the store holds it.",
            )
        },
        defined(
            ("STORAGE.JOURNAL_FLUSH_MS", Kind::Integer { min: 1, max: MOST }, whole(JOURNAL_FLUSH_MS)),
            DATABASE,
            "The milliseconds between two flushes of a database's journal to STORAGE.STORE, each putting what was written since and one manifest, none if nothing was. A change holds from the next flush.",
        ),
        defined(
            ("STORAGE.JOURNAL_BYTES", at_least(LEAST_JOURNAL_BYTES), count(JOURNAL_BYTES)),
            DATABASE,
            "The bytes a database's journal holds past what STORAGE.STORE holds, at which a flush is asked for before STORAGE.JOURNAL_FLUSH_MS ends. A change holds from the next flush.",
        ),
    ]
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

// Unit tests of the store's settings (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D3596. The journal's defaults are
    /// their derivations: a flush each second, the fence check's period,
    /// and a flush asked at a segment of the journal's log, so each lets
    /// go of whole segments.
    #[test]
    fn the_journals_defaults_are_derived() {
        assert_eq!(JOURNAL_FLUSH_MS, FENCE_CHECK_MS);
        assert_eq!(JOURNAL_BYTES, i128::from(crate::log::DEFAULT_SEGMENT_SIZE));
        let [dir, flush, bytes] = journal();
        let shown = |d: &Definition| d.default.to_string();
        assert_eq!([shown(&dir), shown(&flush), shown(&bytes)], [String::new(), "1000".to_owned(), "67108864".to_owned()]);
    }
}
