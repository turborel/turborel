//! \[DESIGN\] The hello that begins each connection between members, and
//! the offer and answer after it (RULES.md D1680, D1683). A connection of
//! the group's link (TBREPL) and one carrying a part (TBPART) begin alike.
//! The member that makes it writes the protocol's name and version and its
//! number, as every build has, and then, as its first frame, an offer of
//! the capabilities its build has, the group it is a member of, and the
//! threads it runs a part another member asks on (RULES.md D1518).
//!
//! ```text
//! hello:  name [8] | member u32
//! offer:  OFFER u8 | capabilities u64 | group u64 | threads u32      (a frame)
//! ```
//!
//! The member that takes it answers with an offer of its own, and each
//! side then speaks the set both have. Integers are little-endian. An
//! offer cut short before its threads, as a build before them sends, or
//! one of 0 threads, states none, and bytes past its threads are left
//! unread, so a later build may add more.
//!
//! A member of a build before offers sends no offer, its first frame being
//! one of its link's, and is taken to offer nothing and to be of the one
//! group (D1683). The member that takes such a connection hands that first
//! frame on as the link's, and notes the member as one of such a build.
//! One that makes a connection to a member so noted waits an attempt's
//! time for an answer that never comes, and then speaks nothing on it,
//! keeping the link. An offer unanswered by a member not so noted fails the
//! attempt, which is made again, as that member may not yet be listening
//! behind an address that takes connections. The offer it sent is refused there as a
//! frame of no message, told once as an event, which changes no state. So a member of an older
//! build is spoken to without what it lacks, and never dropped for it. A
//! member of another group is refused at both ends, the taker answering
//! first, so each side says which groups met.

use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use turborel_replication::capabilities::tags::OFFER;
use turborel_replication::{Capabilities, ReplicaId};

use super::{read_frame, write_frame};

/// \[DESIGN\] The group of a node's one database, all its members', and of
/// a member that names none (RULES.md D1683).
pub(in crate::replication) const ONE_GROUP: u64 = 0;
/// The bytes of the protocol's name and version.
const NAME: usize = 8;
/// The bytes of a member's number.
const MEMBER: usize = size_of::<u32>();
/// The bytes of a set of capabilities, and of a group.
const WORD: usize = size_of::<u64>();
/// The bytes of a count of threads.
const THREADS: usize = size_of::<u32>();
/// The bytes of a hello.
pub(in crate::replication) const LEN: usize = NAME + MEMBER;

/// \[DESIGN\] What a member offers of itself on a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::replication) struct Offer {
    /// What its build has.
    pub offers: Capabilities,
    /// The group it is a member of.
    pub group: u64,
    /// \[EXTENSION\] (RULES.md D1518) The threads it runs a part another
    /// member asks on, its EXECUTOR.WORKERS as the link opened, None if it
    /// states none.
    pub threads: Option<u32>,
}

impl Offer {
    /// \[DESIGN\] What a member of a build before offers is taken to offer,
    /// nothing, as a member of the one group (RULES.md D1683).
    pub(in crate::replication) const ELDER: Offer = Offer { offers: Capabilities::NONE, group: ONE_GROUP, threads: None };

    /// The offer as a frame.
    pub(in crate::replication) fn frame(self) -> Vec<u8> {
        let mut out = vec![OFFER];
        out.extend_from_slice(&self.offers.bits().to_le_bytes());
        out.extend_from_slice(&self.group.to_le_bytes());
        out.extend_from_slice(&self.threads.unwrap_or(0).to_le_bytes());
        out
    }

    /// The offer `frame` is, if it is one. A frame of another tag, or one
    /// cut short before its group, is none. One cut short before its
    /// threads, or stating 0, states none (RULES.md D1518).
    pub(in crate::replication) fn read(frame: &[u8]) -> Option<Offer> {
        let rest = frame.strip_prefix(&[OFFER])?;
        let (offers, rest) = rest.split_first_chunk::<WORD>()?;
        let (group, rest) = rest.split_first_chunk::<WORD>()?;
        let threads = rest.first_chunk::<THREADS>().map(|t| u32::from_le_bytes(*t)).filter(|&t| t > 0);
        Some(Offer { offers: Capabilities::from_bits(u64::from_le_bytes(*offers)), group: u64::from_le_bytes(*group), threads })
    }

    /// The set both this member and member `from`, offering `other`, have,
    /// once they are of one group.
    ///
    /// # Errors
    ///
    /// Why not, as `from` is of another group.
    pub(in crate::replication) fn agreed(self, from: ReplicaId, other: Offer) -> Result<Capabilities, String> {
        if other.group != self.group {
            return Err(format!("member {} is of group {}, and this member of group {}", from.0, other.group, self.group));
        }
        Ok(self.offers.both(other.offers))
    }
}

/// The hello's bytes, the protocol's `name` and member `from`.
pub(in crate::replication) fn hello(name: [u8; NAME], from: ReplicaId) -> Vec<u8> {
    let mut out = name.to_vec();
    out.extend_from_slice(&from.0.to_le_bytes());
    out
}

/// The protocol's name a hello's `bytes` begin with, and its member. A
/// hello always holds both, so the empty name of none is never read.
pub(in crate::replication) fn read_hello(bytes: &[u8; LEN]) -> (&[u8], ReplicaId) {
    let Some((name, member)) = bytes.split_first_chunk::<NAME>() else { return (&[], ReplicaId(0)) };
    (name.as_slice(), ReplicaId(u32::from_le_bytes(member.first_chunk::<MEMBER>().copied().unwrap_or_default())))
}

/// \[DESIGN\] What a member taking a connection learns after its hello,
/// read from `stream`. That is the other's offer, or, of a member of a
/// build before offers, none and the first frame of its link, which is the
/// link's to take.
///
/// # Errors
///
/// Why, as the connection ended first.
pub(in crate::replication) async fn offered<S: AsyncRead + Unpin>(stream: &mut S) -> Result<(Option<Offer>, Option<Vec<u8>>), String> {
    let first = read_frame(stream).await.map_err(|e| format!("nothing after the hello: {e}"))?;
    Ok(match Offer::read(&first) {
        Some(offer) => (Some(offer), None),
        None => (None, Some(first)),
    })
}

/// \[DESIGN\] Answers `theirs`, the offer of member `from` whose connection
/// `stream` this member, offering `ours`, took, if it offered, and gives the
/// set both have (RULES.md D1680). A member that offered nothing is taken
/// as `Offer::ELDER`, and is sent no answer it would not read.
///
/// # Errors
///
/// Why the connection is refused, as the member is of another group,
/// after answering, or the answer could not be written.
pub(in crate::replication) async fn answer<S: AsyncWrite + Unpin>(
    stream: &mut S,
    ours: Offer,
    (from, theirs): (ReplicaId, Option<Offer>),
) -> Result<Capabilities, String> {
    if theirs.is_some() {
        write_frame(stream, &ours.frame()).await.map_err(|e| format!("no answer to the offer written: {e}"))?;
    }
    ours.agreed(from, theirs.unwrap_or(Offer::ELDER))
}

/// \[DESIGN\] Reads, for up to `wait`, the answer to the offer this member,
/// `ours`, wrote on a connection to `to` it made, and gives the set both
/// have (RULES.md D1680) and the threads `to` stated (RULES.md D1518), or
/// none if no offer came back within the wait.
/// A member of a build before offers never answers, and nor does one not
/// yet listening behind an address that takes connections, so the caller
/// tells them apart.
///
/// # Errors
///
/// Why the connection is given up, as it ended or the member is of
/// another group.
pub(in crate::replication) async fn answered<S: AsyncRead + Unpin>(
    stream: &mut S,
    ours: Offer,
    (to, wait): (ReplicaId, Duration),
) -> Result<Option<(Capabilities, Option<u32>)>, String> {
    let theirs = match tokio::time::timeout(wait, read_frame(stream)).await {
        Ok(Ok(frame)) => Offer::read(&frame),
        Ok(Err(e)) => return Err(format!("no answer to the offer: {e}")),
        Err(_) => None,
    };
    theirs.map(|theirs| ours.agreed(to, theirs).map(|spoken| (spoken, theirs.threads))).transpose()
}

#[cfg(test)]
mod tests;
