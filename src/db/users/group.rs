//! \[EXTENSION\] The changes of the group of replicas keeping the
//! database, its members reconfigured and its primacy handed over, by the
//! host program's API and by ALTER DATABASE REPLICATION (RULES.md D57,
//! D1490, D2954).

use crate::db::{Database, Session, api};
use crate::diagnostics::Event;
use crate::error::{Code, Result, SqlError, fail};
use crate::log::record::{Change, Record};

impl Database {
    /// \[EXTENSION\] Reconfigures the group of replicas keeping this
    /// database to `members`, `number=host:port` by commas (RULES.md D57,
    /// ALTER DATABASE REPLICATION MEMBERS). The record of it is appended as
    /// the last of the group's epoch (`Log::reconfigure`) and synced, which
    /// waits for the group to commit it. The next epoch's primary then
    /// serves. A database kept by no group is first made a group of one in
    /// place by the grouping its server set, if one was (RULES.md D2930,
    /// `standby/grouped.rs`).
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if `members` is malformed, with a number 0 or twice or
    /// an address not `host:port`; -910 if the database is kept by no group
    /// and no grouping was set, or it does not serve as its primary; as
    /// `Grouping::group`; -917 while it takes no change;
    /// -919 if a session's call makes it and its database was or is being
    /// opened again since the call began (RULES.md D1413).
    pub fn reconfigure(&self, members: &str) -> Result<()> {
        self.reconfigure_as(members, None)
    }

    /// `reconfigure`, asked by the session user `by`, told with the change
    /// for an audit of who changed the members (RULES.md D2954), or by the
    /// host program's API if none.
    fn reconfigure_as(&self, members: &str, by: Option<&str>) -> Result<()> {
        let parsed = parse_members(members)?;
        if let Some(grouping) = self.grouping_of_none()? {
            self.admitted_snapshot()?.tx.taking_changes()?;
            return self.group_in_place(&*grouping, (members, &parsed), by);
        }
        self.reconfigure_parsed((members, &parsed), by)
    }

    /// `reconfigure` of the group keeping the database, `members` as
    /// written and as `parsed`, asked by `by`.
    pub(in crate::db) fn reconfigure_parsed(&self, (members, parsed): (&str, &[(u32, String)]), by: Option<&str>) -> Result<()> {
        let st = self.admitted_snapshot()?;
        let log = st.log.clone().ok_or_else(|| api("[DESIGN] RULES.md D57: a database with no log is kept by no group"))?;
        st.tx.taking_changes()?;
        // [DESIGN] RULES.md D2939. The members the epoch has already are a
        // change done, as asked again after an outcome unknown.
        if crate::db::standby::already_members(&*log, parsed) {
            return Ok(());
        }
        let record = Record { tx: crate::txn::NO_TRANSACTION, change: Change::Reconfiguration { members: members.to_owned() } }.encode();
        let lsn = log.reconfigure(&record, parsed)?;
        // Committed, the record ends the epoch and the database is deposed,
        // maybe before this sync begins (RULES.md D57). Whether a sync that
        // fails was committed is not known (D2938).
        st.tx.sync_appended(&*log, lsn).map_err(|e| crate::db::standby::outcome_unknown(&e))?;
        self.emit(&Event::Reconfigured { members: members.to_owned(), by: by.map(str::to_owned) });
        Ok(())
    }

    /// \[EXTENSION\] Hands the primacy of the group of replicas keeping this
    /// database to `member`, by one view change (RULES.md D1490, ALTER
    /// DATABASE REPLICATION PRIMARY TO). It returns once this node, the
    /// primary, has given its view up for the member's. The node is then
    /// deposed and opened again in place, as any primary leaving its view.
    ///
    /// # Errors
    ///
    /// SQLCODE -917 while it takes no change, as a backup; -910 if the
    /// database is kept by no group or does not serve as its primary;
    /// -910 (SQLSTATE TBR03) if `member` is no member, the primary already,
    /// or not caught up.
    pub fn hand_over(&self, member: u32) -> Result<()> {
        self.hand_over_as(member, None)
    }

    /// `hand_over`, asked by the session user `by`, told once the primary
    /// has given its view up for an audit of who moved it (RULES.md D2954),
    /// or by the host program's API if none.
    fn hand_over_as(&self, member: u32, by: Option<&str>) -> Result<()> {
        let st = self.snapshot()?;
        let log = st.log.clone().ok_or_else(|| api("[DESIGN] RULES.md D57: a database with no log is kept by no group"))?;
        st.tx.taking_changes()?;
        drop(st);
        log.hand_over(member)?;
        self.emit(&Event::HandedOver { member, by: by.map(str::to_owned) });
        Ok(())
    }
}

impl Session {
    /// ALTER DATABASE REPLICATION PRIMARY TO, which hands the group's
    /// primacy on outside a transaction (`Database::hand_over`), told as
    /// the session user's (RULES.md D2954).
    pub(super) fn hand_over(&self, member: u32) -> Result<()> {
        if self.inner.borrow().tx.is_some() {
            return fail(
                Code::TransactionState,
                "[EXTENSION] the group's primacy is handed on outside a transaction: commit or roll back first",
            );
        }
        let me = self.auth().clone();
        self.db.hand_over_as(member, Some(&me))
    }

    /// ALTER DATABASE REPLICATION MEMBERS, which reconfigures the group
    /// outside a transaction (`Database::reconfigure`), told as the session
    /// user's (RULES.md D2954).
    pub(super) fn reconfigure(&self, members: &str) -> Result<()> {
        if self.inner.borrow().tx.is_some() {
            return fail(Code::TransactionState, "[EXTENSION] the group is reconfigured outside a transaction: commit or roll back first");
        }
        let me = self.auth().clone();
        self.db.reconfigure_as(members, Some(&me))
    }
}

/// `members`, as ALTER DATABASE REPLICATION MEMBERS names them. Each is
/// `number=host:port`, and they are parted by commas. A number 0 or twice,
/// or an address not `host:port`, is refused (SQLCODE -103).
fn parse_members(members: &str) -> Result<Vec<(u32, String)>> {
    let mut parsed: Vec<(u32, String)> = Vec::new();
    for item in members.split(',') {
        let (number, address) = item.split_once('=').ok_or_else(|| malformed(item, "is not number=host:port"))?;
        let number: u32 = number.trim().parse().map_err(|_| malformed(item, "has no member number"))?;
        let address = address.trim();
        let (_, port) = address.rsplit_once(':').ok_or_else(|| malformed(item, "has no host:port"))?;
        if number == 0 || port.parse::<u16>().is_err() {
            return Err(malformed(item, "names member 0, or no port"));
        }
        if parsed.iter().any(|(known, _)| *known == number) {
            return Err(malformed(item, "names a member twice"));
        }
        parsed.push((number, address.to_owned()));
    }
    Ok(parsed)
}

/// The error of a members list refused.
fn malformed(item: &str, why: &str) -> SqlError {
    SqlError::new(Code::SyntaxRule, format!("[EXTENSION] RULES.md D57: in REPLICATION MEMBERS, '{}' {why}", item.trim()))
}
