//! \[EXTENSION\] A restore in place ordered by the range's compute node,
//! and the page node's claim it lets the log nodes take (RULES.md D3750).
//!
//! A page node's certificate is taken for CLAIM only to seed a range no
//! writer claimed (RULES.md D3881), so on its own a page node never fences
//! a writer. A restore in place must fence the range's writer, so the
//! writer orders it. ALTER RANGE, run by a user the compute node lets
//! restore the range, makes an order, 32 bytes from the system's random
//! source, and the compute node claims its own range with no address and
//! a nonce made of the order (`nonce_of`), which fences its own sessions.
//! It sends the order to the page node with RESTORE. The page node claims
//! the range by ORDERED, carrying the order, and the log node takes that
//! claim only while the claim in force has no address and the nonce the
//! order makes (`claimed`). The page node's claim then has that nonce too,
//! so it claims again by the same order as its opening finishes the
//! restore after a crash, the order kept in the restore's intent.
//!
//! The nonce is the first eight bytes of a SHA-256 of a label, the range
//! and the order, so STATUS, which tells anyone the nonce, tells nothing
//! from which the order could be made, and an order is of one range. An
//! order serves once. The compute node's next claim, as it joins the
//! restored range, has a nonce of its own, so the order no longer matches.
//!
//! The status is read before the claim is asked, so a claim that lands
//! between them is fenced by the page node's, as a seed's is (RULES.md
//! D3881). Only the compute node that made the order claims then, as it
//! waits for the page node's answer.

use aws_lc_rs::digest::{SHA256, digest};
use turborel::error::{Code, Result, SqlError};
use turborel_replication::service::{Answer, Refusal, Request};

/// \[EXTENSION\] How a page node's refusal of a restore ends when it
/// refused before deciding, so the range is unchanged and its compute node
/// claims it again and serves on (RULES.md D3750).
pub const UNCHANGED: &str = ", and the range is unchanged";

/// \[EXTENSION\] The bytes of an order.
pub const ORDER_BYTES: usize = 32;

/// What the digest of an order's nonce begins with, so it is the digest
/// of nothing else.
const LABEL: &[u8] = b"turborel restore order\0";

/// \[EXTENSION\] A new order, from the system's random source.
///
/// # Errors
///
/// SQLCODE -915 if the system gives no randomness.
pub fn fresh() -> Result<Vec<u8>> {
    let mut order = vec![0_u8; ORDER_BYTES];
    aws_lc_rs::rand::fill(&mut order).map_err(|_| SqlError::new(Code::Io, "[EXTENSION] the system gave no randomness for an order"))?;
    Ok(order)
}

/// \[EXTENSION\] The nonce of the claims a restore of range `group`
/// ordered by `order` is made under, as the module says.
pub fn nonce_of(group: u64, order: &[u8]) -> u64 {
    let mut input = Vec::with_capacity(LABEL.len().saturating_add(8).saturating_add(order.len()));
    input.extend_from_slice(LABEL);
    input.extend_from_slice(&group.to_le_bytes());
    input.extend_from_slice(order);
    let hashed = digest(&SHA256, &input);
    let mut first = [0_u8; 8];
    first.copy_from_slice(hashed.as_ref().get(..8).unwrap_or(&[0; 8]));
    u64::from_le_bytes(first)
}

/// \[EXTENSION\] A log node's answer to ORDERED, a page node's claim of
/// range `group` by `order`, given as `answer` gives the node's: the claim,
/// as CLAIM with no address and the order's nonce is answered, if the
/// claim in force has no address and that nonce, and otherwise refused.
pub fn claimed(group: u64, order: &[u8], answer: impl Fn(&Request) -> Answer) -> Answer {
    let nonce = nonce_of(group, order);
    let told = answer(&Request::Status { group });
    let Answer::Status(status) = &told else { return told };
    if status.epoch > 0 && status.leader.is_empty() && status.nonce == nonce {
        return answer(&Request::Claim { group, nonce, address: String::new(), link: String::new() });
    }
    Answer::Refused(Refusal::Unbound(format!(
        "[EXTENSION] RULES.md D3750: range {group} was ordered restored by no claim this order made, so a page node claims it only to seed it"
    )))
}

// Unit tests of orders (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use turborel_replication::Lsn;
    use turborel_replication::service::Status;

    use super::*;

    /// A node whose range's claim in force is at `epoch`, of `leader` and
    /// `nonce`, which takes a claim at 6 and answers it.
    fn node(epoch: u64, leader: &str, nonce: u64) -> impl Fn(&Request) -> Answer {
        let leader = leader.to_owned();
        move |request| {
            if matches!(request, Request::Status { .. }) {
                let committed = Lsn(epoch);
                return Answer::Status(Status {
                    known: true,
                    serving: true,
                    committed,
                    epoch,
                    leader: leader.clone(),
                    link: String::new(),
                    nonce,
                    floor: Lsn(0),
                });
            }
            if matches!(request, Request::Claim { address, .. } if address.is_empty()) {
                Answer::Claimed { view: 1, at: Lsn(6) }
            } else {
                Answer::Done
            }
        }
    }

    /// Verifies: [EXTENSION] RULES.md D3750. A page node's claim by an
    /// order is taken while the claim in force has no address and the
    /// nonce the order makes of the range, and taken again so after a
    /// crash. It is refused without that order, by another order, of
    /// another range's nonce, of a claim with an address, a writer's, and
    /// of a range no one claimed, which a seed claims. An order is
    /// random, and its nonce is of one range.
    #[test]
    fn a_page_node_claims_a_range_only_by_its_order() {
        let order = fresh().unwrap();
        assert_eq!(order.len(), ORDER_BYTES);
        assert_ne!(fresh().unwrap(), order, "each order its own");
        let nonce = nonce_of(1, &order);
        assert_ne!(nonce_of(2, &order), nonce, "of one range");
        assert_eq!(claimed(1, &order, node(5, "", nonce)), Answer::Claimed { view: 1, at: Lsn(6) });
        assert_eq!(claimed(1, &order, node(6, "", nonce)), Answer::Claimed { view: 1, at: Lsn(6) }, "again");
        let refused =
            |answer: Answer| matches!(answer, Answer::Refused(Refusal::Unbound(why)) if why.contains("ordered restored by no claim"));
        assert!(refused(claimed(1, &[], node(5, "", nonce))), "no order");
        assert!(refused(claimed(1, &fresh().unwrap(), node(5, "", nonce))), "another order");
        assert!(refused(claimed(2, &order, node(5, "", nonce))), "another range");
        assert!(refused(claimed(1, &order, node(5, "c1:7400", nonce))), "a writer's claim");
        assert!(refused(claimed(1, &order, node(0, "", 0))), "no claim");
    }
}
