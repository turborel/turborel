//! \[DESIGN\] The hello that begins each connection between members, and
//! its answer (RULES.md D1680, D1683). A connection of the group's link
//! (TBREPL) and one carrying a part (TBPART) begin alike. The member that
//! makes it writes the protocol's name and version, its number, the
//! capabilities its build offers and the group it is a member of
//!
//! ```text
//! name [8] | member u32 | capabilities u64 | group u64
//! ```
//!
//! and the member that takes it answers with the capabilities both have
//! and its own group
//!
//! ```text
//! capabilities u64 | group u64
//! ```
//!
//! Integers are little-endian. Each side then speaks only the set both
//! have, so a member of a build that lacks a capability is spoken to
//! without it and never dropped for it, and a bit a later build offers is
//! dropped by the earlier. A member of another group is refused at both
//! ends, the taker telling its group in its answer before it closes, so
//! each side says which groups met. Group 0 is a database's one group.

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use turborel_replication::{Capabilities, ReplicaId};

/// \[DESIGN\] The group of a node's one database, all its members' (RULES.md
/// D1683).
pub(in crate::replication) const ONE_GROUP: u64 = 0;
/// The bytes of the protocol's name and version.
const NAME: usize = 8;
/// The bytes of a member's number.
const MEMBER: usize = size_of::<u32>();
/// The bytes of a set of capabilities, and of a group.
const WORD: usize = size_of::<u64>();
/// The bytes of a hello.
pub(in crate::replication) const LEN: usize = NAME + MEMBER + 2 * WORD;
/// The bytes of an answer.
const ANSWER: usize = 2 * WORD;

/// \[DESIGN\] What a member says of itself as it makes a connection, and
/// what the member that takes it says back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::replication) struct Hello {
    /// The member, its number among the group's.
    pub from: ReplicaId,
    /// What its build offers.
    pub offers: Capabilities,
    /// The group it is a member of.
    pub group: u64,
}

impl Hello {
    /// The hello's bytes, after the protocol's `name`.
    pub(in crate::replication) fn bytes(self, name: &[u8; NAME]) -> Vec<u8> {
        let mut out = name.to_vec();
        out.extend_from_slice(&self.from.0.to_le_bytes());
        out.extend_from_slice(&self.offers.bits().to_le_bytes());
        out.extend_from_slice(&self.group.to_le_bytes());
        out
    }

    /// The protocol's name a hello's `bytes` begin with, and the hello.
    pub(in crate::replication) fn read(bytes: &[u8; LEN]) -> (&[u8], Hello) {
        let (name, rest) = bytes.split_at(NAME);
        let (from, rest) = rest.split_first_chunk::<MEMBER>().map_or(([0; MEMBER], rest), |(f, r)| (*f, r));
        let (offers, group) = u64s(rest);
        (name, Hello { from: ReplicaId(u32::from_le_bytes(from)), offers: Capabilities::from_bits(offers), group })
    }

    /// The set both this member and `other` have, once they are of one
    /// group.
    ///
    /// # Errors
    ///
    /// Why not, as `other` is of another group.
    pub(in crate::replication) fn agreed(self, other: Hello) -> Result<Capabilities, String> {
        if other.group != self.group {
            return Err(format!("member {} is of group {}, and this member of group {}", other.from.0, other.group, self.group));
        }
        Ok(self.offers.both(other.offers))
    }
}

/// The two u64s of `bytes`, 0 for any cut short.
fn u64s(bytes: &[u8]) -> (u64, u64) {
    let (first, rest) = bytes.split_first_chunk::<WORD>().map_or(([0; WORD], bytes), |(f, r)| (*f, r));
    let second = rest.first_chunk::<WORD>().copied().unwrap_or_default();
    (u64::from_le_bytes(first), u64::from_le_bytes(second))
}

/// \[DESIGN\] Answers `theirs`, the hello of a connection `stream` this
/// member, `ours`, took, and gives the set both have (RULES.md D1680).
///
/// # Errors
///
/// Why the connection is refused, as the member is of another group,
/// after answering, or the answer could not be written.
pub(in crate::replication) async fn answer<S: AsyncWrite + Unpin>(
    stream: &mut S,
    ours: Hello,
    theirs: Hello,
) -> Result<Capabilities, String> {
    let agreed = ours.agreed(theirs);
    let mut out = agreed.as_ref().copied().unwrap_or(Capabilities::NONE).bits().to_le_bytes().to_vec();
    out.extend_from_slice(&ours.group.to_le_bytes());
    stream.write_all(&out).await.map_err(|e| format!("no answer to the hello written: {e}"))?;
    stream.flush().await.map_err(|e| format!("no answer to the hello written: {e}"))?;
    agreed
}

/// \[DESIGN\] Reads the answer to the hello this member, `ours`, wrote on
/// a connection to `to` it made, and gives the set both have (RULES.md
/// D1680).
///
/// # Errors
///
/// Why the connection is given up, as no answer came or the member is of
/// another group.
pub(in crate::replication) async fn answered<S: AsyncRead + Unpin>(
    stream: &mut S,
    ours: Hello,
    to: ReplicaId,
) -> Result<Capabilities, String> {
    let mut bytes = [0_u8; ANSWER];
    stream.read_exact(&mut bytes).await.map_err(|e| format!("no answer to the hello: {e}"))?;
    let (both, group) = u64s(&bytes);
    ours.agreed(Hello { from: to, offers: Capabilities::from_bits(both), group })
}

#[cfg(test)]
mod tests;
