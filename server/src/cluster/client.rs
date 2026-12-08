//! \[EXTENSION\] A client of the log service, for one range's group
//! (RULES.md D3102, D3105). It asks the log node it last saw serve as the
//! group's primary, and another as a refusal names one or a link fails.
//! What may be asked again is asked again within its wait, a read, a
//! status, a sync and a floor, as each is the same asked twice. An append
//! is asked once, as a link failed after its records were taken would
//! append them twice. A refusal that it was not taken lets it be asked
//! again, of the primary named.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rustls::ClientConfig;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel_replication::service::{Answer, Refusal, Request, Status};
use turborel_replication::{Lsn, ReplicaId};

use super::clock::{Clock, passed, wall};
use crate::replication::{Ask, Asking, LinkSeen};

mod changes;
#[cfg(test)]
pub(crate) mod claim_held;
mod followed;

/// An error of the client's, the service's answer `what` said.
fn refused(what: &str) -> SqlError {
    SqlError::new(Code::Connection, format!("[EXTENSION] RULES.md D3105: {what}")).with_state(SqlState::CONNECTION_FAILURE)
}

/// \[EXTENSION\] A client of one group's log nodes.
pub struct LogClient {
    group: u64,
    nodes: BTreeMap<u32, Arc<dyn Ask>>,
    /// The node it last saw serve as primary.
    primary: AtomicU32,
    /// The node that last answered as the primary, 0 if none has, and the
    /// latest view an answer named, as INFORMATION_SCHEMA.CLUSTER_RANGES
    /// shows them (RULES.md D3552).
    answered: (AtomicU32, Mutex<Option<u64>>),
    /// How long a request is asked again, and how long between.
    wait: (Duration, Duration),
    /// The time it waits by.
    clock: Arc<dyn Clock>,
    /// The bytes of records a read asks for, or an append carries, at once
    /// (CLUSTER.REQUEST_BYTES, RULES.md D3922).
    request_bytes: u32,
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
        let asked = |address: &String| -> Arc<dyn Ask> { Arc::new(Asking::new(address.clone(), tls.map(Arc::clone), wait.max(tick))) };
        let nodes: BTreeMap<u32, Arc<dyn Ask>> = nodes.iter().map(|(id, address)| (id.0, asked(address))).collect();
        LogClient::over(group, nodes, (wait, tick))
    }

    /// \[EXTENSION\] A client of `group` asking the log nodes `nodes`, by
    /// number, as `new` makes one, as a simulator gives it its members.
    pub fn over(group: u64, nodes: BTreeMap<u32, Arc<dyn Ask>>, wait: (Duration, Duration)) -> LogClient {
        let first = nodes.keys().next().copied().unwrap_or(0);
        let answered = (AtomicU32::new(0), Mutex::new(None));
        let request_bytes = crate::settings::cluster::DEFAULT_REQUEST_BYTES;
        LogClient { group, nodes, primary: AtomicU32::new(first), answered, wait, clock: wall(), request_bytes }
    }

    /// \[EXTENSION\] It, asking for `bytes` of records at once, and
    /// appending as many in one request (CLUSTER.REQUEST_BYTES, RULES.md
    /// D3922).
    #[must_use]
    pub fn asking(self, bytes: u32) -> LogClient {
        LogClient { request_bytes: bytes, ..self }
    }

    /// \[EXTENSION\] The bytes of records it asks for, or appends, at once.
    pub fn request_bytes(&self) -> u32 {
        self.request_bytes
    }

    /// \[EXTENSION\] It, waiting by `clock`, as a simulator gives it.
    #[must_use]
    pub fn timed(self, clock: Arc<dyn Clock>) -> LogClient {
        LogClient { clock, ..self }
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
    /// wait, or the link failed asking what is not asked again. SQLCODE
    /// -104, SQLSTATE 28T02, if a certificate does not bind the group
    /// (RULES.md D3590, D3720).
    pub fn ask(&self, request: &Request, again: bool) -> Result<Answer> {
        let began = self.clock.now();
        loop {
            let node = self.primary.load(Ordering::Relaxed);
            let asking = self.nodes.get(&node).ok_or_else(|| refused("CLUSTER.LOG_NODES names no log node"))?;
            let failed = match asking.ask(request) {
                Ok(answer) => {
                    let Answer::Refused(Refusal::NotPrimary(named)) = answer else { return self.taken(self.answered_by(node, answer)) };
                    let next = named.filter(|n| self.nodes.contains_key(n) && *n != node).unwrap_or_else(|| self.after(node));
                    self.primary.store(next, Ordering::Relaxed);
                    format!("log node {node} serves as no primary of range {}", self.group)
                }
                Err(e) => {
                    self.primary.store(self.after(node), Ordering::Relaxed);
                    // A request not asked again may have been taken, its
                    // answer lost (RULES.md D3115).
                    if !again {
                        return Err(e.with_state(SqlState::TRANSACTION_RESOLUTION_UNKNOWN));
                    }
                    e.msg
                }
            };
            if passed(&*self.clock, began, self.wait.0) {
                return Err(refused(&format!("no log node answered for range {} in time: {failed}", self.group)));
            }
            self.clock.sleep(self.wait.1);
        }
    }

    /// Notes `answer` came from `node` as the primary, if only a primary
    /// gives it, and the view it names, if it names one.
    fn answered_by(&self, node: u32, answer: Answer) -> Answer {
        if primary_only(&answer) {
            self.answered.0.store(node, Ordering::Relaxed);
        }
        if let Answer::Claimed { view, .. } | Answer::Appended { view, .. } = &answer {
            let mut known = self.answered.1.lock().unwrap_or_else(PoisonError::into_inner);
            *known = Some(known.map_or(*view, |was| was.max(*view)));
        }
        answer
    }

    /// \[EXTENSION\] The log node that last answered as the group's
    /// primary, if one has, and the latest view of the group an answer
    /// named, if one did (RULES.md D3552).
    pub fn answered(&self) -> (Option<u32>, Option<u64>) {
        let node = Some(self.answered.0.load(Ordering::Relaxed)).filter(|&n| n > 0);
        (node, *self.answered.1.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// \[EXTENSION\] What its link to each log node shows, by the node's
    /// number (RULES.md D3551).
    pub fn links(&self) -> BTreeMap<u32, LinkSeen> {
        self.nodes.iter().map(|(&id, asking)| (id, asking.seen())).collect()
    }

    /// `answer`, a log node's other than that it serves as no primary, as
    /// the caller takes it. A range a certificate does not bind is taken by
    /// no log node, so it is an error, asked of none again (RULES.md D3590).
    fn taken(&self, answer: Answer) -> Result<Answer> {
        if let Answer::Refused(Refusal::Unbound(why)) = &answer {
            return Err(super::bound::unbound(&format!("range {}: {why}", self.group)));
        }
        Ok(answer)
    }

    /// \[EXTENSION\] What each log node answering holds of the group, by its
    /// number.
    pub fn statuses(&self) -> BTreeMap<u32, Result<Status>> {
        let request = Request::Status { group: self.group };
        self.nodes
            .iter()
            .map(|(id, asking)| {
                let status = asking.ask(&request).and_then(|answer| {
                    let Answer::Status(status) = answer else { return Err(unexpected(&format!("log node {id}'s status"), &answer)) };
                    Ok(status)
                });
                (*id, status)
            })
            .collect()
    }

    /// \[EXTENSION\] Makes the group, if every log node answers that it
    /// holds none, as `create_at` does with its log beginning at the first
    /// position (RULES.md D3101).
    ///
    /// # Errors
    ///
    /// As `create_at`.
    pub fn create(&self) -> Result<bool> {
        self.create_at(Lsn(0))
    }

    /// \[EXTENSION\] The primary's status of the group.
    ///
    /// # Errors
    ///
    /// As `ask`, or SQLCODE -919 if the group is held by none.
    pub fn status(&self) -> Result<Status> {
        let answer = self.ask(&Request::Status { group: self.group }, true)?;
        let Answer::Status(status) = answer else { return Err(unexpected("a status", &answer)) };
        Ok(status)
    }

    /// \[EXTENSION\] Claims the group's log for the writer `nonce` taking
    /// clients at `address` and range links at `link` (RULES.md D3788),
    /// and waits for the claim to commit. Returns its epoch.
    ///
    /// # Errors
    ///
    /// As `ask`.
    pub fn claim(&self, nonce: u64, (address, link): (&str, &str)) -> Result<u64> {
        let request = Request::Claim { group: self.group, nonce, address: address.to_owned(), link: link.to_owned() };
        let claimed = self.ask(&request, true)?;
        let Answer::Claimed { view, at } = claimed else { return Err(unexpected("a claim", &claimed)) };
        #[cfg(test)]
        if address.is_empty() {
            claim_held::point(self.group, claim_held::Kind::Fence, at.0)?;
        }
        self.sync(at, view)?;
        Ok(at.0)
    }

    /// \[EXTENSION\] Claims the group's log by `order`, as a page node
    /// restoring the range its compute node ordered restored, and waits for
    /// the claim to commit. Returns its epoch (`roles/ordered.rs`, RULES.md
    /// D3750).
    ///
    /// # Errors
    ///
    /// As `ask`; SQLCODE -910 if the order is not the claim in force's.
    pub fn claim_ordered(&self, order: &[u8]) -> Result<u64> {
        let claimed = self.ask(&Request::Ordered { group: self.group, order: order.to_vec() }, true)?;
        let Answer::Claimed { view, at } = claimed else { return Err(unexpected("a claim by an order", &claimed)) };
        #[cfg(test)]
        claim_held::point(self.group, claim_held::Kind::Ordered, at.0)?;
        self.sync(at, view)?;
        Ok(at.0)
    }

    /// \[EXTENSION\] Appends `records` as the writer `nonce` of claim
    /// `epoch`, giving their positions and the view that took them.
    ///
    /// # Errors
    ///
    /// As `ask`; SQLCODE -919 if the writer was fenced by a later claim,
    /// or its claim is not committed yet. SQLSTATE 08007 if the records may
    /// have been taken, its answer lost or the member failing part way.
    /// SQLCODE -918, SQLSTATE 53100, if the primary's STORAGE.MAX_BYTES left
    /// no room for them, so none was taken (RULES.md D3425).
    pub fn append(&self, (epoch, nonce): (u64, u64), records: &[Vec<u8>]) -> Result<(u64, Vec<Lsn>)> {
        let answer = self.ask(&Request::Append { group: self.group, epoch, nonce, records: records.to_vec() }, false)?;
        if let Answer::Refused(Refusal::Fenced(now)) = answer {
            return Err(refused(&format!("the writer of claim {epoch} of range {} was fenced by claim {now}", self.group)));
        }
        if let Answer::Refused(Refusal::Full(why)) = &answer {
            return Err(SqlError::new(Code::Resources, why.clone()).with_state(SqlState::DISK_FULL));
        }
        // A member that failed taking the records may have taken them, as a
        // journal write that failed may stand (RULES.md D3115).
        if let Answer::Refused(Refusal::Failed(_)) = &answer {
            return Err(unexpected("an append", &answer).with_state(SqlState::TRANSACTION_RESOLUTION_UNKNOWN));
        }
        let Answer::Appended { view, positions } = answer else { return Err(unexpected("an append", &answer)) };
        Ok((view, positions))
    }

    /// \[EXTENSION\] Waits until the record at `through`, appended in
    /// `view`, is committed, and gives through where the log is.
    ///
    /// # Errors
    ///
    /// As `ask`; SQLCODE -919 if the view ended, so the record is in doubt.
    pub fn sync(&self, through: Lsn, view: u64) -> Result<Lsn> {
        let began = self.clock.now();
        loop {
            let answer = self.ask(&Request::Sync { group: self.group, through, view }, true)?;
            // A member holds a sync a while at most, and answers with the
            // log as it is, so a sync not reached yet is asked again.
            if let Answer::Synced(at) = answer
                && at < through
                && !passed(&*self.clock, began, self.wait.0)
            {
                self.clock.sleep(self.wait.1);
                continue;
            }
            return synced(&answer, through);
        }
    }
}

/// Whether only a group's primary gives `answer`. A backup answers a
/// status, a read and a floor too.
fn primary_only(answer: &Answer) -> bool {
    match answer {
        Answer::Claimed { .. }
        | Answer::Appended { .. }
        | Answer::Synced(_)
        | Answer::Refused(Refusal::Fenced(_))
        | Answer::Refused(Refusal::Unsettled(_))
        // Only a primary hears a writer, so only one answers how long ago
        // (RULES.md D3742).
        | Answer::Heard(_) => true,
        Answer::Status(status) => status.serving,
        Answer::Done
        | Answer::Records { .. }
        | Answer::Pinned(_)
        | Answer::Bytes(_)
        | Answer::Names(_)
        | Answer::Size(_)
        | Answer::Copied(_)
        | Answer::Refused(Refusal::NoGroup)
        | Answer::Refused(Refusal::NotPrimary(_))
        | Answer::Refused(Refusal::Failed(_))
        | Answer::Refused(Refusal::Full(_))
        // Any node refuses a range a certificate does not bind, its role
        // apart (RULES.md D3590).
        | Answer::Refused(Refusal::Unbound(_)) => false,
    }
}

/// The position `answer`, to a sync through `through`, says the log is
/// committed through. An answer short of `through` once the wait is spent
/// is no commit: the record is in doubt, never taken as committed.
fn synced(answer: &Answer, through: Lsn) -> Result<Lsn> {
    match answer {
        Answer::Synced(at) => (*at >= through).then_some(*at).ok_or_else(|| short(*at, through)),
        Answer::Done
        | Answer::Status(_)
        | Answer::Claimed { .. }
        | Answer::Appended { .. }
        | Answer::Records { .. }
        | Answer::Pinned(_)
        | Answer::Bytes(_)
        | Answer::Names(_)
        | Answer::Size(_)
        | Answer::Heard(_)
        | Answer::Copied(_)
        | Answer::Refused(_) => Err(unexpected("a sync", answer)),
    }
}

impl LogClient {
    /// \[EXTENSION\] The clock it waits by, how long a request is asked
    /// again, and how long between.
    pub fn timing(&self) -> (&dyn Clock, Duration, Duration) {
        (&*self.clock, self.wait.0, self.wait.1)
    }

    /// \[EXTENSION\] The records from `from` as `read` gives them, about
    /// its request bytes of them at most.
    ///
    /// # Errors
    ///
    /// As `read`.
    pub fn read_next(&self, from: Lsn) -> Result<Read> {
        self.read(from, self.request_bytes)
    }

    /// \[EXTENSION\] The records committed from `from`, of about `most`
    /// bytes, and through where the log is committed.
    ///
    /// # Errors
    ///
    /// As `ask`; SQLCODE -919 if the records from `from` were let go.
    pub fn read(&self, from: Lsn, most: u32) -> Result<Read> {
        let answer = self.ask(&Request::Read { group: self.group, from, most }, true)?;
        let Answer::Records { committed, records } = answer else { return Err(unexpected("a read", &answer)) };
        Ok((committed, records))
    }

    /// \[EXTENSION\] Tells the group the records before `through` may go.
    ///
    /// # Errors
    ///
    /// As `ask`.
    pub fn floor(&self, through: Lsn) -> Result<()> {
        let answer = self.ask(&Request::Floor { group: self.group, through }, true)?;
        if answer != Answer::Done {
            return Err(unexpected("a floor", &answer));
        }
        Ok(())
    }
}

/// The error of an answer `answer` to `what` that is not its own.
/// A sync still short of `through`, committed through `at` only, when the
/// writer's wait is spent.
fn short(at: Lsn, through: Lsn) -> SqlError {
    let why = format!(
        "[EXTENSION] RULES.md D3102: the log is committed through {} only, short of {}, as the wait ended, so the record is in doubt",
        at.0, through.0
    );
    SqlError::new(Code::Connection, why).with_state(SqlState::CONNECTION_FAILURE)
}

fn unexpected(what: &str, answer: &Answer) -> SqlError {
    let why = match answer {
        Answer::Refused(Refusal::Failed(why) | Refusal::Full(why) | Refusal::Unbound(why)) => why.clone(),
        Answer::Refused(Refusal::NoGroup) => "no node holds such a range".to_owned(),
        Answer::Refused(Refusal::NotPrimary(_) | Refusal::Fenced(_) | Refusal::Unsettled(_))
        | Answer::Done
        | Answer::Status(_)
        | Answer::Claimed { .. }
        | Answer::Appended { .. }
        | Answer::Synced(_)
        | Answer::Records { .. }
        | Answer::Pinned(_)
        | Answer::Bytes(_)
        | Answer::Names(_)
        | Answer::Size(_)
        | Answer::Heard(_)
        | Answer::Copied(_) => format!("{answer:?}"),
    };
    refused(&format!("{what} was answered so: {why}"))
}

/// \[EXTENSION\] Records read, each its position and bytes, and through
/// where the log is committed.
pub type Read = (Lsn, Vec<(Lsn, Vec<u8>)>);
