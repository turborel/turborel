//! \[EXTENSION\] A page node's seed taken by a log node's hub (RULES.md
//! D3881). A page node making a range new from a backup claims the
//! range's group, appends the restore's own records under that claim and
//! syncs them (RULES.md D3600). CLAIM, APPEND and SYNC are a compute
//! node's otherwise, so a page node's certificate is taken for them only
//! as a seed, and the hub keeps that tight.
//!
//! A seed's CLAIM is taken only of a group no writer has claimed, its
//! status showing no claim in force, so a page node never fences a writer
//! but by a restore in place the writer ordered (`roles/ordered.rs`,
//! RULES.md D3750). The claim it takes is kept, by group, with its nonce,
//! and so is a claim by such an order. A seed's APPEND is taken only under
//! a claim so kept, of its epoch and nonce, so a page node never writes
//! under a writer's claim, though STATUS tells anyone the writer's nonce. The group's own relay takes an append only
//! under the claim in force, so once a writer claims the range the seed's
//! appends are fenced. A seed's SYNC, which writes nothing, is taken of a
//! group whose claim a seed took here.
//!
//! What is kept lives in memory alone. A hub started again, or a primary
//! moved to another node, refuses the seed's next append, and the page
//! node undoes the seed and seeds the range anew, as it does after any
//! failure (RULES.md D3600). So what is lost refuses, never widens. A
//! group dropped is forgotten.
//!
//! The status is read before the claim is asked, so a writer's claim that
//! lands between them is fenced by the seed's, once, at the range's first
//! claim. A page node may drop the range's group outright (RULES.md
//! D3603), so that is less than its role may already do.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use turborel_replication::service::{Answer, Refusal, Request};

/// \[EXTENSION\] The claims seeds took through a hub, by group: each
/// claim's epoch and its writer's nonce.
#[derive(Debug, Default)]
pub struct Seeds {
    claims: Mutex<BTreeMap<u64, (u64, u64)>>,
}

impl Seeds {
    /// \[EXTENSION\] The answer to `request`, a seed's, refused for `why`
    /// as any other's, given as `answer` gives the node's, if the module's
    /// rules take it, and otherwise refused as UNBOUND, saying why.
    pub fn answer(&self, request: &Request, why: &str, answer: impl Fn(&Request) -> Answer) -> Answer {
        let group = request.group();
        let kept = self.claims.lock().unwrap_or_else(PoisonError::into_inner).get(&group).copied();
        match request {
            Request::Claim { nonce, .. } => {
                if let Answer::Status(status) = answer(&Request::Status { group })
                    && status.epoch > 0
                {
                    return unbound(why, &format!("range {group} is claimed already, at {}", status.epoch));
                }
                let claimed = answer(request);
                if let Answer::Claimed { at, .. } = &claimed {
                    self.claims.lock().unwrap_or_else(PoisonError::into_inner).insert(group, (at.0, *nonce));
                }
                claimed
            }
            Request::Append { epoch, nonce, .. } => {
                if kept == Some((*epoch, *nonce)) {
                    return answer(request);
                }
                unbound(why, &format!("the claim at {epoch} of range {group} is no claim a seed took here"))
            }
            Request::Sync { .. } => {
                if kept.is_some() {
                    return answer(request);
                }
                unbound(why, &format!("no seed took a claim of range {group} here"))
            }
            Request::Status { .. }
            | Request::Create { .. }
            | Request::CreateAt { .. }
            | Request::Drop { .. }
            | Request::Floor { .. }
            | Request::Read { .. }
            | Request::Pin { .. }
            | Request::Unpin { .. }
            | Request::Get { .. }
            | Request::List { .. }
            | Request::Size { .. }
            | Request::Follow { .. }
            | Request::Followers { .. }
            | Request::Copy { .. }
            | Request::Restore { .. }
            | Request::Ordered { .. } => unbound(why, "it is no request of a seed"),
        }
    }

    /// \[EXTENSION\] The answer to ORDERED, `request`, a page node's claim
    /// of a range by the order of a restore in place, given as `answer`
    /// gives the node's, which checks the order (`roles/ordered.rs`,
    /// RULES.md D3750). A claim taken is kept as a seed's is, so the
    /// restore's appends and syncs are taken under it alone.
    pub fn ordered(&self, request: &Request, answer: impl Fn(&Request) -> Answer) -> Answer {
        let claimed = answer(request);
        if let (Request::Ordered { group, order }, Answer::Claimed { at, .. }) = (request, &claimed) {
            let nonce = super::ordered::nonce_of(*group, order);
            self.claims.lock().unwrap_or_else(PoisonError::into_inner).insert(*group, (at.0, nonce));
        }
        claimed
    }

    /// \[EXTENSION\] Forgets the claim a seed took of `group`, as the
    /// group is dropped.
    pub fn forget(&self, group: u64) {
        self.claims.lock().unwrap_or_else(PoisonError::into_inner).remove(&group);
    }
}

/// The refusal of a seed's request refused for `why` as any other's, and
/// as a seed's for `seed`.
fn unbound(why: &str, seed: &str) -> Answer {
    let said = format!("{why}, and a page node asks it only to seed a range no writer has claimed, but {seed}");
    Answer::Refused(Refusal::Unbound(said))
}

#[cfg(test)]
mod tests {
    use turborel_replication::Lsn;
    use turborel_replication::service::Status;

    use super::*;

    /// A node whose group 1's claim in force is at `epoch`, which takes
    /// a claim at 6 and answers every other request done.
    fn node(epoch: u64) -> impl Fn(&Request) -> Answer {
        move |request| {
            if matches!(request, Request::Status { .. }) {
                let (leader, committed) = (String::new(), Lsn(epoch));
                return Answer::Status(Status {
                    known: true,
                    serving: true,
                    committed,
                    epoch,
                    leader,
                    nonce: 0,
                    floor: Lsn(0),
                    link: String::new(),
                });
            }
            if matches!(request, Request::Claim { .. }) { Answer::Claimed { view: 1, at: Lsn(6) } } else { Answer::Done }
        }
    }

    /// Whether `answer` is a seed's refusal saying `why`.
    fn refused(answer: &Answer, why: &str) -> bool {
        matches!(answer, Answer::Refused(Refusal::Unbound(said)) if said.contains("CLAIM is asked") && said.contains(why))
    }

    /// Verifies: [EXTENSION] RULES.md D3881. A seed's claim is taken of a
    /// group no writer has claimed, and refused of one claimed already.
    /// Its appends are taken under the claim it took, of that epoch and
    /// nonce, and refused under another nonce (a writer's, which STATUS
    /// tells) or another epoch. A sync is taken of a group a seed claimed
    /// here and refused of another. A group dropped is forgotten, its
    /// appends and syncs refused. A request no seed asks is refused.
    #[test]
    fn a_seed_claims_only_a_range_unclaimed_and_writes_under_its_own_claim() {
        let seeds = Seeds::default();
        let why = "CLAIM is asked by a node of role compute alone";
        let claim = Request::Claim { group: 1, nonce: 9, address: String::new(), link: String::new() };
        assert!(refused(&seeds.answer(&claim, why, node(4)), "claimed already, at 4"));
        assert_eq!(seeds.answer(&claim, why, node(0)), Answer::Claimed { view: 1, at: Lsn(6) });
        let append = |epoch: u64, nonce: u64| Request::Append { group: 1, epoch, nonce, records: Vec::new() };
        assert_eq!(seeds.answer(&append(6, 9), why, node(6)), Answer::Done);
        assert!(refused(&seeds.answer(&append(6, 7), why, node(6)), "no claim a seed took here"));
        assert!(refused(&seeds.answer(&append(5, 9), why, node(6)), "no claim a seed took here"));
        let sync = |group: u64| Request::Sync { group, through: Lsn(7), view: 1 };
        assert_eq!(seeds.answer(&sync(1), why, node(6)), Answer::Done);
        assert!(refused(&seeds.answer(&sync(2), why, node(0)), "no seed took a claim of range 2"));
        seeds.forget(1);
        assert!(refused(&seeds.answer(&append(6, 9), why, node(6)), "no claim a seed took here"));
        assert!(refused(&seeds.answer(&sync(1), why, node(6)), "no seed took a claim"));
        assert!(refused(&seeds.answer(&Request::Drop { group: 1 }, why, node(0)), "no request of a seed"));
    }
}
