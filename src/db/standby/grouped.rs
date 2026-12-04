//! \[EXTENSION\] A database kept by no group made a group of one in place
//! (RULES.md D2930, D2931). ALTER DATABASE REPLICATION MEMBERS on such a
//! database asks the `Grouping` its server set, which makes it the group's
//! one member and primary by `Database::regroup`. The members named beside
//! it are then added by the reconfiguration the statement runs on any
//! group, and join as any new member does. Without a grouping, as in a
//! program that embeds the database, the statement is refused, as kept by
//! no group.
//!
//! \[DESIGN\] `regroup` keeps the handle, its jobs, settings, sinks and
//! system tables, as a replica's database opened again in place does
//! (`standby/reopen.rs`). Its service is ended, so the sessions of the
//! service before are refused from then on and their clients connect
//! again, to the same address. A login meanwhile is refused as the
//! database is being opened again (SQLSTATE 08T02, RULES.md D2918). It is
//! recovered from its files and closed cleanly, a checkpoint holding every
//! change, so its log need hold none. Its directory is then changed, by what the grouping gives, to
//! hold the group's journal in place of its log, beginning where that log
//! ended. Opened again over the group's log storage, it follows from
//! there, and its replica promotes it as it serves. So the positions of
//! its log rise on, past those its files and its archive hold.

use std::sync::Arc;

use super::super::files::Mode;
use super::super::formats::FileFormats;
use super::super::stores::{LogStorage, StorePlace};
use super::super::{Database, api};
use super::reopen::Opening;
use crate::diagnostics::{Event, Extension};
use crate::error::{Code, Result, SqlError, SqlState};
use crate::log::Lsn;
use crate::sync::{read, write};
use crate::txn::Held;

/// \[EXTENSION\] What makes a database kept by no group a group of one in
/// place, an extension point (RULES.md D2930, R-SAFE-3). A server sets it
/// on a database it opened from a directory as itself.
///
/// Its contract follows.
/// * `group` is called by ALTER DATABASE REPLICATION MEMBERS, by the
///   database's owner, outside a transaction, on a database kept by no
///   group. The members are those the statement names, each its number and
///   `host:port`, valid and each named once.
/// * It makes the database a group of one in place by `Database::regroup`,
///   its node the member it takes of `members`, and returns once the
///   database serves as that group's primary. The statement then adds the
///   other members.
/// * A failure before `regroup` changes nothing. A failure of `regroup`
///   leaves the database as `regroup` says.
/// * It may call back into the database, as it is called with no lock
///   held (RULES.md R-ERR-4).
pub trait Grouping: Send + Sync {
    /// Its name, for diagnostics.
    fn name(&self) -> &'static str;
    /// Makes `db` a group of one in place, as the contract says.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database cannot be made a group, as its node's
    /// settings say no member it can take; `Database::regroup`'s.
    fn group(&self, db: &Database, members: &[(u32, String)]) -> Result<()>;
}

/// \[EXTENSION\] What changes a database's directory, closed cleanly, to
/// hold a group's journal in place of its log (`Database::regroup`). It is
/// given the place, and the position before which the database's files
/// hold every record of its log, where the journal's records begin.
pub type Regrouping<'a> = &'a dyn Fn(&StorePlace<'_>, Lsn) -> Result<()>;

impl Database {
    /// \[EXTENSION\] Makes `grouping` what makes the database a group of
    /// one in place, in place of any set before (RULES.md D2930).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned.
    pub fn set_grouping(&self, grouping: Box<dyn Grouping>) -> Result<()> {
        let grouping: Arc<dyn Grouping> = Arc::from(grouping);
        *write(self.storages().grouping())? = Some(Arc::clone(&grouping));
        self.emit(&Event::Registered { kind: Extension::Grouping, name: grouping.name().to_owned() });
        Ok(())
    }

    /// What makes it a group of one in place, if one was set and no group
    /// keeps its log yet, as no group's log storage is set.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned.
    pub(in crate::db) fn grouping_of_none(&self) -> Result<Option<Arc<dyn Grouping>>> {
        if self.log_storage_set()?.is_some() {
            return Ok(None);
        }
        Ok(read(self.storages().grouping())?.clone())
    }

    /// \[EXTENSION\] ALTER DATABASE REPLICATION MEMBERS of a database kept
    /// by no group, `members` as written and as `parsed`, asked by `by`
    /// (RULES.md D2930, D2954).
    /// `grouping` makes it a group of one, and the other members are added
    /// by reconfiguring that group. Its work ends the service the
    /// statement's call was admitted under, so it is done as the
    /// database's own.
    ///
    /// # Errors
    ///
    /// As `Grouping::group`, and as `Database::reconfigure` of the group.
    pub(in crate::db) fn group_in_place(
        &self,
        grouping: &dyn Grouping,
        (members, parsed): (&str, &[(u32, String)]),
        by: Option<&str>,
    ) -> Result<()> {
        let _own = Database::unadmitted();
        grouping.group(self, parsed)?;
        if parsed.len() > 1 {
            return self.reconfigure_parsed((members, parsed), by);
        }
        self.emit(&Event::Reconfigured { members: members.to_owned(), by: by.map(str::to_owned) });
        Ok(())
    }

    /// \[EXTENSION\] Makes the database, opened from its files and kept by
    /// no group, a group of one in place, as the module's documentation
    /// tells (RULES.md D2931). `storage` is the group's log storage, and
    /// `regrouping` changes its directory to hold the group's journal.
    /// Returns through where it then holds the log, following it. Its
    /// background work stops meanwhile.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it was not opened from its files, a group keeps its
    /// log, a transaction of the call is open, or its files held index
    /// entries owed, so it could not be closed cleanly. Then, or if
    /// `regrouping` fails, it is opened again as it was, its sessions
    /// ended. As opening it from its files, which failing leaves it serving
    /// nothing until its server starts again.
    pub fn regroup(&self, storage: Box<dyn LogStorage>, regrouping: Regrouping<'_>) -> Result<Lsn> {
        let opening = self.first_opening("is made a group of one in place")?;
        if self.log_storage_set()?.is_some() {
            return Err(api("[EXTENSION] RULES.md D2931: a group keeps the database's log already"));
        }
        self.background_closing();
        let made = self.regrouped(&opening, storage, regrouping);
        self.background_reopened();
        made
    }

    /// `regroup`'s work, no background work's thread running.
    fn regrouped(&self, opening: &Opening, storage: Box<dyn LogStorage>, regrouping: Regrouping<'_>) -> Result<Lsn> {
        self.begin_again(opening)?;
        let changed = self
            .closed_in_place()
            .and_then(|(formats, through)| regrouping(&StorePlace::new(&opening.fs, &opening.dir, &formats), through));
        if let Err(failed) = changed {
            self.begin_again(opening)?;
            self.service_opened();
            return Err(failed);
        }
        self.snapshot()?.tx.hold(Some(Held::Deposed));
        self.end_service(opening, "it is made a group of one")?;
        self.set_log_storage(storage)?;
        self.open_managed(&opening.fs, &opening.dir, &opening.options, Mode::Follow)?;
        let holds = self.follow_committed()?;
        self.service_opened();
        Ok(holds)
    }

    /// Closes it cleanly in place, recovered, and gives the formats of its
    /// files and the position before which they hold every record of its
    /// log.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if index entries were owed, so the close was not clean,
    /// or a transaction is open; as `close_in_place`.
    fn closed_in_place(&self) -> Result<(FileFormats, Lsn)> {
        let formats = {
            let st = self.snapshot()?;
            st.layout(&st.settings)?.formats
        };
        let through = self.close_in_place()?;
        let through = through.ok_or_else(|| {
            api("[EXTENSION] RULES.md D2931: index entries were owed, so the database was not closed cleanly: run it again")
        })?;
        Ok((formats, through))
    }

    /// Ends its service and opens it again from its files to serve, as it
    /// was, recovered (RULES.md D2931). Its sessions are refused from then
    /// on, and logins until `service_opened`.
    fn begin_again(&self, opening: &Opening) -> Result<()> {
        self.snapshot()?.tx.hold(Some(Held::Deposed));
        self.end_service(opening, "it is made a group of one")?;
        self.open_managed(&opening.fs, &opening.dir, &opening.options, Mode::Serve).map(drop)
    }
}

/// \[DESIGN\] The answer to a change of members whose record was appended
/// and whose sync failed, `failed` (RULES.md D2938). The group may have
/// committed the change, as its replica halts or its view or epoch ends
/// before the statement learns of it, so it is a connection lost, whose
/// outcome is unknown (SQLSTATE 08006), never a failure. The client
/// connects again and reads INFORMATION_SCHEMA.REPLICAS.
pub(in crate::db) fn outcome_unknown(failed: &SqlError) -> SqlError {
    let why = format!(
        "[DESIGN] RULES.md D2938: the change of members was asked of the group, which may have committed it, so connect again and read \
         INFORMATION_SCHEMA.REPLICAS: {}",
        failed.described()
    );
    SqlError::new(Code::Connection, why).with_state(SqlState::CONNECTION_FAILURE)
}

/// \[DESIGN\] Whether `parsed`, the members a change names, are the
/// members of the epoch of the group keeping `log`, numbers and addresses
/// alike, in any order (RULES.md D2939). Such a change is done already,
/// as when a client asks again a change answered as a connection lost.
pub(in crate::db) fn already_members(log: &dyn crate::log::Log, parsed: &[(u32, String)]) -> bool {
    let Some(mut members) = log.members() else { return false };
    let mut named = parsed.to_vec();
    members.sort_unstable();
    named.sort_unstable();
    members == named
}
