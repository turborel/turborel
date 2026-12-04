//! \[EXTENSION\] A client of the log service, for one range's group
//! (RULES.md D3102, D3105). It asks the log node it last saw serve as the
//! group's primary, and another as a refusal names one or a link fails.
//! What may be asked again is asked again within its wait, a read, a
//! status, a sync and a floor, as each is the same asked twice. An append
//! is asked once, as a link failed after its records were taken would
//! append them twice. A refusal that it was not taken lets it be asked
//! again, of the primary named.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use rustls::ClientConfig;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel_replication::service::{Answer, Refusal, Request, Status};
use turborel_replication::{Lsn, ReplicaId};

use crate::replication::Asking;

/// An error of the client's, the service's answer `what` said.
fn refused(what: &str) -> SqlError {
    SqlError::new(Code::Connection, format!("[EXTENSION] RULES.md D3105: {what}")).with_state(SqlState::CONNECTION_FAILURE)
}

/// \[EXTENSION\] A client of one group's log nodes.
pub struct LogClient {
    group: u64,
    nodes: BTreeMap<u32, Asking>,
    /// The node it last saw serve as primary.
    primary: AtomicU32,
    /// How long a request is asked again, and how long between.
    wait: (Duration, Duration),
}

impl LogClient {
    /// \[EXTENSION\] A client of `group` on the log nodes `nodes`, its
    /// links secured by `tls` if given. A request is asked again for
    /// `wait` at most, `tick` between.
    pub fn new(
        group: u64,
        nodes: &BTreeMap<ReplicaId, String>,
        tls: Option<&Arc<ClientConfig>>,
        (wait, tick): (Duration, Duration),
    ) -> LogClient {
        let nodes: BTreeMap<u32, Asking> =
            nodes.iter().map(|(id, address)| (id.0, Asking::new(address.clone(), tls.map(Arc::clone), wait.max(tick)))).collect();
        let first = nodes.keys().next().copied().unwrap_or(0);
        LogClient { group, nodes, primary: AtomicU32::new(first), wait: (wait, tick) }
    }

    /// \[EXTENSION\] Its group.
    pub fn group(&self) -> u64 {
        self.group
    }

    /// The node after `node`, the first after the last.
    fn after(&self, node: u32) -> u32 {
        let next = self.nodes.range(node.saturating_add(1)..).next().or_else(|| self.nodes.iter().next());
        next.map_or(node, |(id, _)| *id)
    }

    /// \[EXTENSION\] The primary's answer to `request`, asked again as the
    /// module's documentation tells if `again`. A refusal other than of a
    /// member serving as no primary is the answer.
    ///
    /// # Errors
    ///
    /// SQLCODE -919, SQLSTATE 08006, if no primary answered within the
    /// wait, or the link failed asking what is not asked again.
    pub fn ask(&self, request: &Request, again: bool) -> Result<Answer> {
        let deadline = Instant::now().checked_add(self.wait.0).unwrap_or_else(Instant::now);
        loop {
            let node = self.primary.load(Ordering::Relaxed);
            let asking = self.nodes.get(&node).ok_or_else(|| refused("CLUSTER.LOG_NODES names no log node"))?;
            let failed = match asking.ask(request) {
                Ok(Answer::Refused(Refusal::NotPrimary(named))) => {
                    let next = named.filter(|n| self.nodes.contains_key(n) && *n != node).unwrap_or_else(|| self.after(node));
                    self.primary.store(next, Ordering::Relaxed);
                    format!("log node {node} serves as no primary of range {}", self.group)
                }
                Ok(answer) => return Ok(answer),
                Err(e) if again => {
                    self.primary.store(self.after(node), Ordering::Relaxed);
                    e.msg
                }
                Err(e) => {
                    self.primary.store(self.after(node), Ordering::Relaxed);
                    return Err(e);
                }
            };
            if Instant::now() >= deadline {
                return Err(refused(&format!("no log node answered for range {} in time: {failed}", self.group)));
            }
            thread::sleep(self.wait.1);
        }
    }

    /// \[EXTENSION\] What each log node answering holds of the group, by its
    /// number.
    pub fn statuses(&self) -> BTreeMap<u32, Result<Status>> {
        let request = Request::Status { group: self.group };
        self.nodes
            .iter()
            .map(|(id, asking)| {
                let status = match asking.ask(&request) {
                    Ok(Answer::Status(status)) => Ok(status),
                    Ok(other) => Err(refused(&format!("log node {id} answered a status with {other:?}"))),
                    Err(e) => Err(e),
                };
                (*id, status)
            })
            .collect()
    }

    /// \[EXTENSION\] Makes the group, if every log node answers that it
    /// holds none. One that holds it, or one not answering, leaves it to
    /// be made by recovery or by a later call, so a node that lost its
    /// files never makes a group anew that others hold (RULES.md D3101).
    /// Returns whether the group is held now by some node.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if a node refuses to make it.
    pub fn create(&self) -> Result<bool> {
        let statuses = self.statuses();
        if statuses.values().any(|s| s.as_ref().is_ok_and(|s| s.known)) {
            return Ok(true);
        }
        if statuses.values().any(Result::is_err) {
            return Ok(false);
        }
        for (id, asking) in &self.nodes {
            match asking.ask(&Request::Create { group: self.group })? {
                Answer::Done => {}
                other => return Err(refused(&format!("log node {id} answered a creation with {other:?}"))),
            }
        }
        Ok(true)
    }

    /// \[EXTENSION\] The primary's status of the group.
    ///
    /// # Errors
    ///
    /// As `ask`, or SQLCODE -919 if the group is held by none.
    pub fn status(&self) -> Result<Status> {
        match self.ask(&Request::Status { group: self.group }, true)? {
            Answer::Status(status) => Ok(status),
            other => Err(unexpected("a status", &other)),
        }
    }

    /// \[EXTENSION\] Claims the group's log for the writer `nonce` taking
    /// clients at `address`, and waits for the claim to commit. Returns
    /// its epoch.
    ///
    /// # Errors
    ///
    /// As `ask`.
    pub fn claim(&self, nonce: u64, address: &str) -> Result<u64> {
        let claimed = self.ask(&Request::Claim { group: self.group, nonce, address: address.to_owned() }, true)?;
        let Answer::Claimed { view, at } = claimed else { return Err(unexpected("a claim", &claimed)) };
        self.sync(at, view)?;
        Ok(at.0)
    }

    /// \[EXTENSION\] Appends `records` as the writer of claim `epoch`,
    /// giving their positions and the view that took them.
    ///
    /// # Errors
    ///
    /// As `ask`; SQLCODE -919 if the writer was fenced by a later claim.
    pub fn append(&self, epoch: u64, records: &[Vec<u8>]) -> Result<(u64, Vec<Lsn>)> {
        match self.ask(&Request::Append { group: self.group, epoch, records: records.to_vec() }, false)? {
            Answer::Appended { view, positions } => Ok((view, positions)),
            Answer::Refused(Refusal::Fenced(now)) => {
                Err(refused(&format!("the writer of claim {epoch} of range {} was fenced by claim {now}", self.group)))
            }
            other => Err(unexpected("an append", &other)),
        }
    }

    /// \[EXTENSION\] Waits until the record at `through`, appended in
    /// `view`, is committed, and gives through where the log is.
    ///
    /// # Errors
    ///
    /// As `ask`; SQLCODE -919 if the view ended, so the record is in doubt.
    pub fn sync(&self, through: Lsn, view: u64) -> Result<Lsn> {
        match self.ask(&Request::Sync { group: self.group, through, view }, true)? {
            Answer::Synced(at) if at >= through => Ok(at),
            other => Err(unexpected("a sync", &other)),
        }
    }

    /// \[EXTENSION\] The records committed from `from`, of about `most`
    /// bytes, and through where the log is committed.
    ///
    /// # Errors
    ///
    /// As `ask`; SQLCODE -919 if the records from `from` were let go.
    pub fn read(&self, from: Lsn, most: u32) -> Result<(Lsn, Vec<(Lsn, Vec<u8>)>)> {
        match self.ask(&Request::Read { group: self.group, from, most }, true)? {
            Answer::Records { committed, records } => Ok((committed, records)),
            other => Err(unexpected("a read", &other)),
        }
    }

    /// \[EXTENSION\] Tells the group the records before `through` may go.
    ///
    /// # Errors
    ///
    /// As `ask`.
    pub fn floor(&self, through: Lsn) -> Result<()> {
        match self.ask(&Request::Floor { group: self.group, through }, true)? {
            Answer::Done => Ok(()),
            other => Err(unexpected("a floor", &other)),
        }
    }
}

/// The error of an answer `answer` to `what` that is not its own.
fn unexpected(what: &str, answer: &Answer) -> SqlError {
    let why = match answer {
        Answer::Refused(Refusal::Failed(why)) => why.clone(),
        Answer::Refused(Refusal::NoGroup) => "the log nodes hold no such range".to_owned(),
        other => format!("{other:?}"),
    };
    refused(&format!("{what} was answered so: {why}"))
}
