//! \[EXTENSION\] [ISO/IEC 9075:1992 §21.1] INFORMATION_SCHEMA.SETTINGS
//! shows the settings (RULES.md D36). It is an object "associated with
//! INFORMATION_SCHEMA" this implementation adds.

use super::{Seen, SystemTable, identifier, text, text_column, yes};
use crate::catalog::ColumnDesc;
use crate::error::Result;
use crate::settings::{Effect, Source};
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
/// whether the value set waits for a restart.
pub(super) struct Settings;

impl SystemTable for Settings {
    fn name(&self) -> &'static str {
        "SETTINGS"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        let description = u32::try_from(DESCRIPTION_LENGTH).unwrap_or(u32::MAX);
        vec![
            identifier("SETTING_NAME", true),
            text_column(("SETTING_VALUE", VALUE_LENGTH), true),
            text_column(("VALUE_SOURCE", 8), true),
            text_column(("DEFAULT_VALUE", VALUE_LENGTH), true),
            text_column(("VALUE_KIND", VALUE_LENGTH), true),
            text_column(("IS_SESSION_SETTABLE", 3), true),
            text_column(("TAKES_EFFECT", 11), true),
            text_column(("DESCRIPTION", description), true),
            text_column(("STARTED_VALUE", VALUE_LENGTH), false),
            text_column(("IS_PENDING", 3), true),
        ]
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        let shown = |v: &Value| Value::Char(v.to_string().chars().take(usize::try_from(VALUE_LENGTH).unwrap_or(usize::MAX)).collect());
        Ok(seen
            .state
            .settings
            .list(seen.own)
            .into_iter()
            .map(|l| {
                let d = &l.definition;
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
                    shown(&l.value),
                    text(source),
                    shown(&d.default),
                    shown(&Value::Char(d.kind.described().into())),
                    yes(d.per_session),
                    text(effect),
                    text(&d.doc),
                    l.started.as_ref().map_or(Value::Null, shown),
                    yes(l.started.as_ref().is_some_and(|v| v.to_literal() != l.value.to_literal())),
                ]
            })
            .collect())
    }
}
