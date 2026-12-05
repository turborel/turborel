//! \[EXTENSION\] The settings by which a replica group's new member is
//! seeded from a backup and the archive (RULES.md D1492). They are the
//! node's own, read as it starts, and only where its directory is not
//! there yet (`replication::prepare`). Each names a target, so its value
//! is seen as the members' addresses are (RULES.md D3520).

use turborel::settings::{Definition, Kind};
use turborel::value::Value;

use super::{MAX_TEXT, addressed};

/// \[EXTENSION\] The location of the backup target whose newest backup a
/// new member's directory is made from, or empty for none, so the member
/// takes a copy of the primary's files.
pub const SEED_BACKUP: &str = "REPLICATION.SEED_BACKUP";
/// \[EXTENSION\] The location of the archive whose records past the backup
/// a new member's journal is seeded with, or empty for none.
pub const SEED_ARCHIVE: &str = "REPLICATION.SEED_ARCHIVE";

/// The seeding settings, as `declare_replication` declares them.
pub(super) fn definitions() -> [Definition; 2] {
    let text = Kind::Text { max: MAX_TEXT };
    let empty = || Value::Char(String::new().into());
    [
        addressed(
            SEED_BACKUP,
            text.clone(),
            empty(),
            "The location of the backup target whose newest backup this node's directory is made from as it joins its group, if the directory is not there yet; empty, it takes a copy of the primary's files.",
        ),
        addressed(
            SEED_ARCHIVE,
            text,
            empty(),
            "The location of the archive whose records past the seeding backup this node takes, so it catches up from the group's log; empty, none.",
        ),
    ]
}
