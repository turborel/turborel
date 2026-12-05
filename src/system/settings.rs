//! \[EXTENSION\] [ISO/IEC 9075:1992 §21.1] INFORMATION_SCHEMA.SETTINGS
//! shows the settings (RULES.md D36). It is an object "associated with
//! INFORMATION_SCHEMA" this implementation adds. A setting that names an
//! address, a path or a target shows its values to the owner, and to the
//! role that acts on what it names, alone, and NULL to any other user, as
//! its declaration says (`SeenBy`, RULES.md D3520).

use super::{Seen, SystemTable, cut_at, identifier, text, text_column, yes};
use crate::catalog::ColumnDesc;
use crate::error::Result;
use crate::settings::{Effect, SeenBy, Source};
use crate::storage::Row;
use crate::value::Value;

/// How long a value or default of the SETTINGS table may be. It is as long
/// as the longest value a built-in or the server's setting takes, which is
/// a path (`Kind::Text`). A plug-in's longer value is cut to it.
const VALUE_LENGTH: u32 = 1024;
/// How long a setting's description may be (`Settings::declare` refuses one longer).
pub const DESCRIPTION_LENGTH: usize = 512;

/// \[EXTENSION\] [ISO/IEC 9075:1992 §21.1] INFORMATION_SCHEMA.SETTINGS.
/// A row is a setting (RULES.md D36). It gives the value the session sees,
/// where it comes from, its default, the values it takes, whether a session
/// may set it, when a change takes effect, and what it does. A setting read
/// once as its reader starts also gives the value it started with, and
/// whether the value set waits for a restart. The values, the default and
/// the value it started with are NULL to a user not to see them
/// (RULES.md D3520).
pub(super) struct Settings;

/// \[EXTENSION\] Whether the statement's user sees the values of a
/// setting `by` says who sees (RULES.md D3520). Each role's check counts
/// the owner in.
fn sees(seen: &Seen<'_>, by: SeenBy) -> bool {
    match by {
        SeenBy::Everyone => true,
        SeenBy::Owner => seen.is_owner(),
        SeenBy::Replication => seen.administers_replication(),
        SeenBy::Operator => seen.operates(),
        SeenBy::Backup => seen.may_back_up(),
    }
}

impl SystemTable for Settings {
    fn name(&self) -> &'static str {
        "SETTINGS"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        let description = u32::try_from(DESCRIPTION_LENGTH).unwrap_or(u32::MAX);
        vec![
            identifier("SETTING_NAME", true),
            text_column(("SETTING_VALUE", VALUE_LENGTH), false),
            text_column(("VALUE_SOURCE", 8), true),
            text_column(("DEFAULT_VALUE", VALUE_LENGTH), false),
            text_column(("VALUE_KIND", VALUE_LENGTH), true),
            text_column(("IS_SESSION_SETTABLE", 3), true),
            text_column(("TAKES_EFFECT", 11), true),
            text_column(("DESCRIPTION", description), true),
            text_column(("STARTED_VALUE", VALUE_LENGTH), false),
            text_column(("IS_PENDING", 3), true),
        ]
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        let shown = |v: &Value| cut_at(&v.to_string(), VALUE_LENGTH);
        Ok(seen
            .state
            .settings
            .list(seen.own)
            .into_iter()
            .map(|l| {
                let d = &l.definition;
                let value = |v: &Value| if sees(seen, d.seen_by) { shown(v) } else { Value::Null };
                let source = match l.source {
                    Source::Default => "DEFAULT",
                    Source::Database => "DATABASE",
                    Source::Session => "SESSION",
                    Source::Node => "NODE",
                };
                let effect = match d.effect {
                    Effect::Statement => "STATEMENT",
                    Effect::Transaction => "TRANSACTION",
                    Effect::Connection => "CONNECTION",
                    Effect::Start => "START",
                    Effect::Creation => "CREATION",
                };
                vec![
                    text(&d.name),
                    value(&l.value),
                    text(source),
                    value(&d.default),
                    shown(&Value::Char(d.kind.described().into())),
                    yes(d.per_session),
                    text(effect),
                    text(&d.doc),
                    l.started.as_ref().map_or(Value::Null, value),
                    yes(l.started.as_ref().is_some_and(|v| v.to_literal() != l.value.to_literal())),
                ]
            })
            .collect())
    }
}
