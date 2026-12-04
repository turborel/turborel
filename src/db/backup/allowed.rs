//! \[DESIGN\] The node's bound on where a statement of backups may send the
//! database, BACKUP.TARGETS (RULES.md D3050 to D3054). BACKUP DATABASE and
//! RESCAN BACKUP TARGET are held to it before they open their target, so a
//! refusal makes no directory and writes nothing. CREATE RESTORE POINT
//! names no target, its record going to the log and the archive alone. SET
//! DATABASE of ARCHIVE.TARGET is held to it too, so the owner, held as any
//! user is, cannot archive to, nor then back up to, a place the operator
//! did not list. A program's own calls are the host's, as the list is,
//! and are not held.

use crate::backup::allowed;
use crate::db::Database;
use crate::error::Result;
use crate::settings::{ARCHIVE_TARGET, BACKUP_TARGETS};
use crate::value::Value;

impl Database {
    /// \[DESIGN\] Refuses `location`, named by a statement of backups,
    /// unless the node's BACKUP.TARGETS lists none, or it or ARCHIVE.TARGET
    /// holds it (RULES.md D3050, D3051).
    ///
    /// # Errors
    ///
    /// SQLCODE -104, SQLSTATE 42T02, as `backup::allowed` refuses it;
    /// -910 if the database is closed.
    pub(in crate::db) fn target_allowed(&self, location: &str) -> Result<()> {
        let st = self.snapshot()?;
        allowed(st.settings.word(BACKUP_TARGETS), st.settings.word(ARCHIVE_TARGET), location)
    }

    /// \[DESIGN\] Refuses SET DATABASE of the setting `name` to `value` if
    /// it is ARCHIVE.TARGET and names a location the node's BACKUP.TARGETS
    /// does not hold (RULES.md D3053). The ARCHIVE.TARGET it replaces allows
    /// nothing here, and an empty one, which archives nowhere, is allowed.
    ///
    /// # Errors
    ///
    /// As `target_allowed`.
    pub(in crate::db) fn archive_target_allowed(&self, name: &str, value: &Value) -> Result<()> {
        let st = self.snapshot()?;
        let Value::Char(location) = value else { return Ok(()) };
        if st.settings.key(name) != Some(ARCHIVE_TARGET) || location.trim().is_empty() {
            return Ok(());
        }
        allowed(st.settings.word(BACKUP_TARGETS), "", location)
    }
}
