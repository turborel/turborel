//! \[DESIGN\] BACKUP.TARGETS, the node operator's list of where a statement
//! of backups may send the database (RULES.md D3050, D3054). It is the
//! node's, as the hold is, given by `--set` or the configuration file and
//! taken again on SIGHUP, and never by SQL, so the owner it holds cannot
//! widen it (`HOST_ONLY`).

use super::super::builtin::{DATABASE, defined, text};
use super::super::{Definition, Key, Kind};

/// BACKUP.TARGETS, after the operator's hold.
pub const BACKUP_TARGETS: Key = Key(108);

/// What parts the locations of BACKUP.TARGETS, as PLUGINS.DIRECTORIES's
/// directories are parted. No location of a directory or a scheme needs
/// it, a drive's `:` and a path's `\` among them.
pub const TARGET_SEPARATOR: char = ';';

/// \[DESIGN\] The most characters of the list, room for many locations of
/// a full path each.
const TARGETS_LENGTH: usize = 65_536;

/// The setting of the targets allowed.
pub(super) fn definition() -> Definition {
    Definition {
        node: true,
        ..defined(
            ("BACKUP.TARGETS", Kind::Text { max: TARGETS_LENGTH }, text("")),
            DATABASE,
            "The locations, or prefixes of locations, separated by ';', that BACKUP DATABASE and RESCAN BACKUP TARGET may name, of a directory as a path or dir:PATH, or of a scheme as scheme:rest. Any other is refused with SQLSTATE 42T02 before anything is written, and so is SET DATABASE of an ARCHIVE.TARGET it does not list. ARCHIVE.TARGET is always allowed. Empty allows every location. It holds the owner too, is given by --set or the configuration file, never by SQL, holds at once, and SIGHUP takes it again from the file.",
        )
    }
}
