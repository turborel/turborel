//! \[DESIGN\] The setting of host plug-ins (RULES.md D229). These are the
//! programs serving the points beneath the database. The node declares
//! them as it starts, and SQL may not set them, as the host gives
//! PLUGINS.DIRECTORIES.

use super::builtin::text;
use super::{Definition, Effect, Key, Kind, SeenBy};

/// PLUGINS.HOST.
pub const PLUGINS_HOST: Key = Key(78);

/// The most characters of the list of host plug-ins.
const LIST: Kind = Kind::Text { max: 65_536 };

/// The settings of host plug-ins, in the order of their keys.
pub(super) fn definitions() -> [Definition; 1] {
    [Definition {
        name: "PLUGINS.HOST".to_owned(),
        kind: LIST,
        default: text(""),
        per_session: false,
        node: true,
        effect: Effect::Start,
        doc: "The host plug-ins the node starts before the database opens, each name=directory, its program's SHA-256 digest pinned by @digest after the directory, separated by ';'. Empty, as it is until the host sets it, means none. The host sets it; SQL may not.".to_owned(),
        // [EXTENSION] It names the plug-ins' directories (RULES.md D3520).
        seen_by: SeenBy::Owner,
    }]
}
