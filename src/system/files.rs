//! \[EXTENSION\] [ISO/IEC 9075:1992 §21.1] INFORMATION_SCHEMA.FILES shows
//! each file the database holds (RULES.md D56). It is an object
//! "associated with INFORMATION_SCHEMA" this implementation adds. A row
//! gives where the file is, its kind, its class of durability, whether its
//! descriptor is open, and its reads, writes and syncs. As with
//! MEMORY_RESERVATIONS, only the database's owner, and a user granted the
//! role MONITOR the owner created (`Seen::may_monitor`, RULES.md D2482),
//! see the rows. A monitor's PATH is the file's name alone, so the
//! directories of the node are the owner's to see.

use std::path::Path;

use super::{Seen, SystemTable, count, counted, cut_at, text, text_column, yes};
use crate::catalog::ColumnDesc;
use crate::error::Result;
use crate::storage::Row;
use crate::value::Value;

/// \[DESIGN\] The longest path shown.
const PATH_LENGTH: u32 = 1024;

/// \[DESIGN\] The length of the longest name of a class of durability,
/// DURABLE AT COMMIT (`FileClass::name`).
const CLASS_LENGTH: u32 = 17;

/// \[EXTENSION\] INFORMATION_SCHEMA.FILES.
pub(super) struct Files;

impl SystemTable for Files {
    fn name(&self) -> &'static str {
        "FILES"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        vec![
            text_column(("PATH", PATH_LENGTH), true),
            text_column(("KIND", 7), true),
            text_column(("CLASS", CLASS_LENGTH), false),
            text_column(("IS_OPEN", 3), true),
            counted("READS", true),
            counted("WRITES", true),
            counted("SYNCS", true),
        ]
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        if !seen.may_monitor() {
            return Ok(Vec::new());
        }
        // A monitor sees each file's name, not the directories that hold it (RULES.md D2482).
        let whole = seen.is_owner();
        let shown = |p: &Path| {
            let named = if whole { None } else { p.file_name() };
            cut_at(&named.map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned()), PATH_LENGTH)
        };
        Ok(seen
            .state
            .files
            .infos()
            .into_iter()
            .map(|f| {
                vec![
                    shown(&f.path),
                    text(f.kind.name()),
                    f.class.map_or(Value::Null, |c| text(c.name())),
                    yes(f.open),
                    count(f.reads),
                    count(f.writes),
                    count(f.syncs),
                ]
            })
            .collect())
    }
}
