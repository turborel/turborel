//! \[EXTENSION\] The members a transport links, each at its address, with
//! the queue its frames wait in and the task keeping its link (RULES.md
//! D57). A member removed by a reconfiguration is linked for a while yet,
//! as it leaves. The members are read from REPLICATION.MEMBERS here too.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

use tokio::task::JoinHandle;
use turborel::error::Result;
use turborel_replication::ReplicaId;

use super::queue::{Queue, Sends};
use super::{LEAVING_GRACE, host_and_port, refused};

/// The members of the epoch, each at its address, and the queue its frames
/// wait in (`net/queue.rs`). Once the transport serves, each has the task
/// keeping its link. Before that, the queue waits for the task.
#[derive(Default)]
pub(super) struct Linked {
    pub(super) members: Vec<ReplicaId>,
    pub(super) addresses: BTreeMap<ReplicaId, String>,
    pub(super) queues: BTreeMap<ReplicaId, Arc<Queue>>,
    pub(super) waiting: BTreeMap<ReplicaId, Arc<Queue>>,
    pub(super) keepers: BTreeMap<ReplicaId, JoinHandle<()>>,
    /// Members removed, leaving the group, linked still until
    /// `LEAVING_GRACE` passes from when each was removed.
    pub(super) leaving: BTreeMap<ReplicaId, Instant>,
    /// \[DESIGN\] The members whose last connection to this one made no
    /// offer, of a build before offers, which never answer one (RULES.md
    /// D1680).
    pub(super) elders: BTreeSet<ReplicaId>,
    /// \[EXTENSION\] The threads each member stated in the offer of its
    /// last link opened, either way, if it stated any (RULES.md D1518).
    pub(super) stated: BTreeMap<ReplicaId, u32>,
}

impl Linked {
    /// Adds member `member` at `address`. Its queue is made, its frames
    /// counted in `sends`, and waits for a task.
    pub(super) fn add(&mut self, member: ReplicaId, address: String, sends: &Arc<Sends>) {
        let queue = Queue::new(Arc::clone(sends));
        self.queues.insert(member, Arc::clone(&queue));
        self.waiting.insert(member, queue);
        self.addresses.insert(member, address);
        if !self.members.contains(&member) {
            self.members.push(member);
            self.members.sort_unstable();
        }
    }

    /// Notes whether member `member`'s connection to this one made an
    /// offer (RULES.md D1680), and the threads it stated in it, none if
    /// it made none.
    pub(super) fn offered(&mut self, member: ReplicaId, (offered, threads): (bool, Option<u32>)) {
        if offered {
            self.elders.remove(&member);
        } else {
            self.elders.insert(member);
        }
        self.state(member, threads);
    }

    /// \[EXTENSION\] Notes the threads member `member` stated in the offer
    /// of a link just opened, none if it stated none (RULES.md D1518).
    pub(super) fn state(&mut self, member: ReplicaId, threads: Option<u32>) {
        match threads {
            Some(threads) => self.stated.insert(member, threads),
            None => self.stated.remove(&member),
        };
    }

    /// Removes member `member`. It is no member from now on, but is linked
    /// still for a while as it leaves.
    pub(super) fn remove(&mut self, member: ReplicaId) {
        self.members.retain(|&m| m != member);
        self.leaving.insert(member, Instant::now());
    }

    /// Lets go the links to members leaving whose grace passed. Their
    /// queues are dropped and their tasks ended.
    pub(super) fn let_go(&mut self) {
        let gone: Vec<ReplicaId> = self.leaving.iter().filter(|(_, since)| since.elapsed() >= LEAVING_GRACE).map(|(id, _)| *id).collect();
        for member in gone {
            self.leaving.remove(&member);
            self.queues.remove(&member);
            self.waiting.remove(&member);
            self.addresses.remove(&member);
            if let Some(keeper) = self.keepers.remove(&member) {
                keeper.abort();
            }
        }
    }

    /// Whether `member` is linked, as a member or one leaving.
    pub(super) fn linked(&self, member: ReplicaId) -> bool {
        self.members.contains(&member) || self.leaving.contains_key(&member)
    }
}

/// \[EXTENSION\] The members REPLICATION.MEMBERS names, each its number,
/// `=`, and `host:port`, separated by commas.
///
/// # Errors
///
/// SQLCODE -910 if an entry is malformed, a number is 0 or named twice.
pub fn members_of(text: &str) -> Result<BTreeMap<ReplicaId, String>> {
    let mut members = BTreeMap::new();
    for entry in text.split(',').map(str::trim).filter(|e| !e.is_empty()) {
        let (number, address) = entry.split_once('=').ok_or_else(|| refused(&format!("{entry} is not NUMBER=host:port")))?;
        let number = number
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|&n| n > 0)
            .ok_or_else(|| refused(&format!("{entry}: a member's number is 1 or more")))?;
        host_and_port(address)?;
        let named_before = members.insert(ReplicaId(number), address.trim().to_owned()).is_some();
        if named_before {
            return Err(refused(&format!("member {number} is named twice")));
        }
    }
    Ok(members)
}
