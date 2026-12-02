//! \[EXTENSION\] [ISO/IEC 9075:1992 §21.1] INFORMATION_SCHEMA.ARCHIVE_STATUS
//! (RULES.md D1615), an object "associated with INFORMATION_SCHEMA" this
//! implementation adds. It is one row of where the archiving of the log
//! stands. That is the archive's target and the timeline archived under,
//! as the settings name them, the archiver's state, and the last record
//! archived once the archiver listed the archive. Only the database's
//! owner, and a user granted the role BACKUP the owner created
//! (`Seen::may_back_up`, RULES.md D2481), see it.
//!
//! The state is OFF while ARCHIVE.MODE is OFF, HELD while the database
//! follows its group or was deposed, TIMELINE TAKEN while the archive
//! holds the timeline as another lineage's (SQLSTATE TBB03), and
//! ARCHIVING otherwise. A timeline taken is refused a round each and told
//! once, so the operator reads it here.

use std::sync::Arc;

use super::{Seen, SystemTable, count, counted, cut_at, text, text_column};
use crate::catalog::ColumnDesc;
use crate::db::backup::Backups as Kept;
use crate::error::Result;
use crate::settings::{ARCHIVE_MODE, ARCHIVE_TARGET, ARCHIVE_TIMELINE};
use crate::storage::Row;
use crate::value::Value;

/// \[DESIGN\] The longest target shown, cut there, as a location is.
const TEXT_LENGTH: u32 = 1024;
/// The length of the longest state, TIMELINE TAKEN.
const STATE_LENGTH: u32 = 14;

/// \[EXTENSION\] INFORMATION_SCHEMA.ARCHIVE_STATUS.
pub(super) struct ArchiveStatus(pub(super) Arc<Kept>);

/// The archiver's state, as the module says, of whether ARCHIVE.MODE is
/// `on`, the database `held` from serving, and the timeline archived under
/// `taken`.
fn state_of((on, held, taken): (bool, bool, bool)) -> &'static str {
    if !on {
        "OFF"
    } else if held {
        "HELD"
    } else if taken {
        "TIMELINE TAKEN"
    } else {
        "ARCHIVING"
    }
}

impl SystemTable for ArchiveStatus {
    fn name(&self) -> &'static str {
        "ARCHIVE_STATUS"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        vec![
            text_column(("TARGET", TEXT_LENGTH), true),
            counted("TIMELINE", true),
            text_column(("STATE", STATE_LENGTH), true),
            counted("LAST_ARCHIVED", false),
        ]
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        if !seen.may_back_up() {
            return Ok(Vec::new());
        }
        let settings = &seen.state.settings;
        let timeline = u32::try_from(settings.integer(ARCHIVE_TIMELINE)).unwrap_or(1);
        let (taken, archived) = self.0.archiver_stands()?;
        let held = seen.state.tx.held().is_some();
        let state = state_of((settings.is_on(ARCHIVE_MODE), held, taken == Some(timeline)));
        Ok(vec![vec![
            cut_at(settings.word(ARCHIVE_TARGET), TEXT_LENGTH),
            count(timeline),
            text(state),
            archived.map_or(Value::Null, |at| count(at.0)),
        ]])
    }
}

#[cfg(test)]
mod tests {
    use super::state_of;

    /// Verifies: [EXTENSION] RULES.md D1615. The state is OFF before all
    /// else, then HELD, then TIMELINE TAKEN, and ARCHIVING otherwise. Each
    /// condition is shown to decide it alone against ARCHIVING (MC/DC).
    #[test]
    fn the_state_is_decided_in_order() {
        assert_eq!(state_of((true, false, false)), "ARCHIVING");
        assert_eq!(state_of((false, false, false)), "OFF");
        assert_eq!(state_of((true, true, false)), "HELD");
        assert_eq!(state_of((true, false, true)), "TIMELINE TAKEN");
        assert_eq!(state_of((false, true, true)), "OFF");
        assert_eq!(state_of((true, true, true)), "HELD");
    }
}
