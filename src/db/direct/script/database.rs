//! \[EXTENSION\] What of a script is the database's own and of no schema
//! (RULES.md D4164). It is written only when no schema is named. These are
//! the database's settings, by SET DATABASE, its extensions, by CREATE
//! EXTENSION at the version it has, its users (`database/users.rs`), its
//! roles and their grants (`database/roles.rs`), and the spatial reference
//! systems and linear referencing methods it defines (`extended.rs`).
//!
//! A setting is written if the database holds a value of it. One the
//! node's, the host's alone, fixed once the database is created, or the
//! archive's timeline is passed over, as SET DATABASE refuses each, so the
//! script runs in any database. DATABASE.READ_ONLY is set last of all, so
//! the script's own statements run before it refuses them.

mod roles;
mod users;

pub(super) use roles::role_acting;

use super::{Cx, Item, Phase, Script, Space, global, ident, literal};
use crate::error::Result;
use crate::settings::Effect;
use crate::value::Value;

/// \[EXTENSION\] The kind of a row that sets a setting.
const SETTING: &str = "SETTING";
/// \[EXTENSION\] The kind of a row that creates an extension.
const EXTENSION: &str = "EXTENSION";
/// The setting that makes the database refuse every change, set last.
const READ_ONLY: &str = "DATABASE.READ_ONLY";
/// The setting of the archive's timeline, which no statement sets
/// (RULES.md D1597).
const TIMELINE: &str = "ARCHIVE.TIMELINE";

/// Adds the database's own statements to `script`, if it is written
/// whole.
///
/// # Errors
///
/// SQLCODE -900 of a role that cannot be made again as it was
/// (`database/roles.rs`).
pub(super) fn add(cx: &Cx<'_>, script: &mut Script) -> Result<()> {
    if !cx.whole() {
        return Ok(());
    }
    extensions(cx, script);
    settings(cx, script);
    users::add(cx, script);
    roles::add(cx, script)?;
    super::extended::systems(cx, script);
    Ok(())
}

/// Adds SET DATABASE of each setting the database holds a value of and a
/// statement may set, but DATABASE.READ_ONLY (`read_only`). A setting a
/// plug-in declares comes after its extension is created.
fn settings(cx: &Cx<'_>, script: &mut Script) {
    for (name, value) in cx.st.settings.database_values() {
        if name == READ_ONLY || !settable(cx, &name) {
            continue;
        }
        let mut item = set_database(&name, &value);
        if let Some(owner) = cx.st.settings.owner(&name) {
            item = item.needing(Space::Extension, &global(&owner.plugin));
        }
        script.push(item);
    }
}

/// Whether SET DATABASE sets `name` in any database. It is not the
/// host's, nor fixed as the database is created, nor the archive's
/// timeline.
fn settable(cx: &Cx<'_>, name: &str) -> bool {
    let settings = &cx.st.settings;
    let creation = settings.key(name).and_then(|k| settings.definition(k)).is_some_and(|d| d.effect == Effect::Creation);
    !settings.host_only(name) && !creation && name != TIMELINE
}

/// SET DATABASE of `name` to `value`, run with no transaction open.
fn set_database(name: &str, value: &Value) -> Item {
    let written = name.split('.').map(ident).collect::<Vec<_>>().join(".");
    let sql = format!("SET DATABASE {written} = {}", value.to_literal());
    Item::new(Phase::Before, SETTING, sql).defining(Space::Other, &global(name)).outside()
}

/// Adds SET DATABASE of DATABASE.READ_ONLY, if the database holds a value
/// of it and the script is written whole. It is called once every family
/// has added its statements, so it comes last (RULES.md D4163).
pub(super) fn read_only(cx: &Cx<'_>, script: &mut Script) {
    if !cx.whole() {
        return;
    }
    let held = cx.st.settings.database_values().into_iter().find(|(n, _)| n == READ_ONLY);
    if let Some((name, value)) = held {
        let mut item = set_database(&name, &value);
        item.phase = Phase::After;
        script.push(item);
    }
}

/// Adds CREATE EXTENSION of each extension a statement named, at exactly
/// the version the database has, as its catalog is the lock of its
/// packages (RULES.md D171). One created only as another required it is
/// made again by that one's.
fn extensions(cx: &Cx<'_>, script: &mut Script) {
    for e in cx.st.catalog.extensions().iter().filter(|e| e.explicit) {
        let sql = format!("CREATE EXTENSION {} VERSION {}", ident(&e.name), literal(&format!("={}", e.version)));
        script.push(Item::new(Phase::Before, EXTENSION, sql).defining(Space::Extension, &global(&e.name)));
    }
}
