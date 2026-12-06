//! \[EXTENSION\] The statements of backups (RULES.md D160, D164, D166) and
//! of copies (RULES.md D1543), and the restore in place of a cluster's
//! range (RULES.md D3750). They are BACKUP DATABASE, CREATE RESTORE POINT,
//! RESCAN BACKUP TARGET, CREATE DATABASE COPY, DROP DATABASE COPY and ALTER
//! RANGE, each run outside a transaction. The first three are run by the
//! database's owner or a user granted the role BACKUP the owner created
//! (RULES.md D2481), and the copies' and ALTER RANGE by the owner or a
//! holder of OPERATOR. The first and the third name only a target the
//! node's BACKUP.TARGETS allows, the owner's as any other's (RULES.md
//! D3050, `allowed.rs`). A backup run so is canceled as any statement is
//! (`Session::canceller`), between two chunks or records. What it wrote
//! is then removed, and the history records it canceled. A backup's id, once it is done, is in
//! INFORMATION_SCHEMA.BACKUPS.

use std::path::PathBuf;

use super::{BackupOptions, CopyOptions};
use crate::ast::{CopyPoint, UserStatement};
use crate::backup::seed::RecoveryTarget;
use crate::db::{Completion, Session};
use crate::error::{At, Code, Result, SqlError, SqlState};
use crate::value::datetime::{MICROS_PER_MINUTE, Moment, parse, utc_of_unix};

/// \[EXTENSION\] The point `point` names, as recovery stops at it. A
/// timestamp string is read as a TIMESTAMP literal's, in UTC unless it
/// writes its `<time zone interval>`, as the log's commit times are.
///
/// # Errors
///
/// SQLCODE -301, SQLSTATE 22007, if the timestamp string writes no
/// timestamp.
fn target_of(point: &CopyPoint) -> Result<RecoveryTarget> {
    Ok(match point {
        CopyPoint::End => RecoveryTarget::End,
        CopyPoint::Position(p) => RecoveryTarget::Position(crate::log::Lsn(*p)),
        CopyPoint::Point(name) => RecoveryTarget::Point(name.clone()),
        CopyPoint::Timestamp(text, at) => RecoveryTarget::Time(unix_micros_of(text, *at)?),
    })
}

/// \[EXTENSION\] The microseconds from the Unix epoch to the instant the
/// timestamp string `text`, written at `at`, names. It is read as a
/// TIMESTAMP literal's, in UTC unless it writes its `<time zone interval>`,
/// as the log's commit times and a user's certificate cutoff are (RULES.md
/// D1543, D3021).
///
/// # Errors
///
/// SQLCODE -301, SQLSTATE 22007, if the timestamp string writes no
/// timestamp.
pub(in crate::db) fn unix_micros_of(text: &str, at: usize) -> Result<i64> {
    let written = parse(Moment::Timestamp, text).ok_or_else(|| {
        SqlError::at(Code::Data, at, format!("[ISO/IEC 9075:1992 §5.3 SR22] '{text}' is no timestamp string"))
            .with_state(SqlState::INVALID_DATETIME_FORMAT)
    })?;
    let zone = i64::from(written.zone.unwrap_or(0)).saturating_mul(MICROS_PER_MINUTE);
    Ok(written.local.saturating_sub(zone).saturating_sub(utc_of_unix(0)))
}

impl Session {
    /// Runs `stmt` if it is a statement of backups. Returns its completion,
    /// or none if it is another of the owner's statements.
    ///
    /// # Errors
    ///
    /// SQLCODE -917 in a transaction, -104 if the session's identifier is
    /// not the owner's, nor a holder's of BACKUP of the first three nor of
    /// OPERATOR of the copies, with SQLSTATE 42T01 if it holds OPERATOR
    /// (RULES.md D3004), and -920 if
    /// canceled. Else as `Database::backup`,
    /// `create_restore_point`, `rescan_target`, `create_copy` or
    /// `drop_copy` fails. SQLCODE -104, SQLSTATE 42T02, of a target the
    /// node's BACKUP.TARGETS does not allow.
    pub(in crate::db) fn backup_statement(&self, stmt: &UserStatement) -> Result<Option<Completion>> {
        match stmt {
            UserStatement::Backup { location, incremental, label } => {
                self.as_backer("BACKUP DATABASE")?;
                self.db.target_allowed(location)?;
                let options = BackupOptions { location: location.clone(), incremental: incremental.clone(), label: label.clone() };
                self.db.backup_stopping(&options, Some(&self.canceller()))?;
            }
            UserStatement::RestorePoint { name: (name, at) } => {
                self.as_backer("CREATE RESTORE POINT")?;
                self.db.create_restore_point(name).or_at(*at)?;
            }
            UserStatement::Rescan { location } => {
                self.as_backer("RESCAN BACKUP TARGET")?;
                self.db.target_allowed(location)?;
                self.db.rescan_target(location)?;
            }
            UserStatement::CreateCopy { location: (location, at), point } => {
                self.as_operator("CREATE DATABASE COPY", true)?;
                let options = CopyOptions { dir: PathBuf::from(location), target: target_of(point)? };
                self.db.create_copy(&options).or_at(*at)?;
            }
            UserStatement::DropCopy { location: (location, at) } => {
                self.as_operator("DROP DATABASE COPY", true)?;
                self.db.drop_copy(&PathBuf::from(location)).or_at(*at)?;
            }
            UserStatement::RestoreRange { range: (range, at), point } => {
                self.as_operator("ALTER RANGE", true)?;
                self.db.restore_range(*range, &target_of(point)?).or_at(*at)?;
            }
            UserStatement::HandRange { range: (range, at), action } => {
                self.as_operator("ALTER RANGE", true)?;
                self.hand_range(*range, action).or_at(*at)?;
            }
            UserStatement::Create { .. }
            | UserStatement::Alter { .. }
            | UserStatement::RoleCreator { .. }
            | UserStatement::Protected { .. }
            | UserStatement::StatementLog { .. }
            | UserStatement::Properties { .. }
            | UserStatement::Cutoff { .. }
            | UserStatement::SignIn { .. }
            | UserStatement::Drop { .. }
            | UserStatement::Owner { .. }
            | UserStatement::Members { .. }
            | UserStatement::Primary { .. } => return Ok(None),
        }
        Ok(Some(Completion::Success))
    }

    /// \[DESIGN\] Refuses `what`, a statement of backups, in a transaction,
    /// or of a user neither the owner nor one the predefined role BACKUP is
    /// applicable to (RULES.md D2481, D3000).
    ///
    /// # Errors
    ///
    /// SQLCODE -917 in a transaction; -104 of another user, with SQLSTATE
    /// 42T01 of a holder of OPERATOR, which the role does not permit
    /// (RULES.md D3004).
    fn as_backer(&self, what: &str) -> Result<()> {
        if self.inner.borrow().tx.is_some() {
            let msg = format!("[EXTENSION] {what} runs outside a transaction: commit or roll back first");
            return Err(SqlError::new(Code::TransactionState, msg));
        }
        let (st, auth) = (self.own_snapshot()?, self.auth());
        if crate::system::holds_well_known(&st, &auth, crate::system::BACKUP) {
            return Ok(());
        }
        let msg = format!("[EXTENSION] only the database's owner, or a user granted the role BACKUP, runs {what}, and {auth} is neither");
        Err(st.operator_refused(&auth, what).unwrap_or_else(|| SqlError::new(Code::Privilege, msg)))
    }
}
