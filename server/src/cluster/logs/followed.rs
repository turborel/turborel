//! \[EXTENSION\] The followers a log node hears of each range, and when it
//! last heard the range's writer (RULES.md D3740, D3742). Only the group's
//! primary answers, as a follower and a writer ask the primary, and what
//! it notes is its own, kept in memory and never in the group's log. A
//! follower asks FOLLOW every tick, naming where it takes a part's links,
//! and is offered to the writer while it was heard within the lease. The
//! writer asks FOLLOWERS every tick, which tells that it is alive, and a
//! follower's FOLLOW is answered with how long ago that was. A claim this
//! node has not heard its writer under yet counts as heard when it first
//! sees the claim, so a primary new to a group, or a claim new to it,
//! gives its writer the whole time before it is taken for lost.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use turborel_replication::service::{Answer, Refusal, Request, Status};

/// \[DESIGN\] The ticks a follower's FOLLOW is offered to the writer
/// after it was heard. A follower asks each tick, so one missed ask or a
/// slow answer keeps it, and one stopped is offered no more after these.
/// The consensus gives up a primary it has not heard for its view
/// timeout, and a follower is given up as soon, so its lease is that.
pub fn lease_ticks() -> u64 {
    turborel_replication::VrOptions::default().view_timeout_ticks
}

/// What a node heard of one group.
#[derive(Default)]
struct Heard {
    /// Each follower by its number, where it takes parts and when it last
    /// asked.
    followers: BTreeMap<u64, (String, Instant)>,
    /// The writer last heard, by its nonce, and when.
    writer: Option<(u64, Instant)>,
}

/// \[EXTENSION\] What a log node heard of its groups' followers and
/// writers.
pub struct Followed {
    groups: Mutex<BTreeMap<u64, Heard>>,
    lease: Duration,
}

impl Followed {
    /// Heard of none, a follower offered for `lease` after it asked.
    pub fn new(lease: Duration) -> Followed {
        Followed { groups: Mutex::default(), lease }
    }

    /// The answer to `request`, a FOLLOW or FOLLOWERS of a group whose
    /// member here is told by `status`, its primary `primary` if it is not
    /// that. None of any other request.
    pub fn answer(&self, request: &Request, (status, primary): (&Status, Option<u32>)) -> Option<Answer> {
        let (group, now) = (request.group(), Instant::now());
        let follow = match request {
            Request::Follow { holder, address, .. } => Some((*holder, address)),
            Request::Followers { .. } => None,
            Request::Status { .. }
            | Request::Create { .. }
            | Request::Claim { .. }
            | Request::Append { .. }
            | Request::Sync { .. }
            | Request::Read { .. }
            | Request::Floor { .. }
            | Request::Pin { .. }
            | Request::Unpin { .. }
            | Request::Get { .. }
            | Request::List { .. }
            | Request::Size { .. }
            | Request::CreateAt { .. }
            | Request::Drop { .. }
            | Request::Copy { .. }
            | Request::Restore { .. }
            | Request::Ordered { .. } => return None,
        };
        if !status.serving {
            return Some(Answer::Refused(Refusal::NotPrimary(primary)));
        }
        let mut groups = self.groups.lock().unwrap_or_else(PoisonError::into_inner);
        let heard = groups.entry(group).or_default();
        // A claim not heard under yet counts as heard now.
        let writer = *heard.writer.get_or_insert((status.nonce, now));
        let since = if writer.0 == status.nonce { writer.1 } else { now };
        if let Some((holder, address)) = follow {
            heard.followers.insert(holder, (address.clone(), now));
            heard.writer = Some((status.nonce, since));
            let silent = now.saturating_duration_since(since).as_millis();
            return Some(Answer::Heard(u64::try_from(silent).unwrap_or(u64::MAX)));
        }
        let Request::Followers { nonce, .. } = request else { return None };
        if *nonce != status.nonce {
            return Some(Answer::Refused(Refusal::Fenced(status.epoch)));
        }
        heard.writer = Some((*nonce, now));
        let lease = self.lease;
        heard.followers.retain(|_, (_, at)| now.saturating_duration_since(*at) <= lease);
        // A standby that takes no part names no address.
        let mut addresses: Vec<String> =
            heard.followers.values().map(|(address, _)| address.clone()).filter(|address| !address.is_empty()).collect();
        addresses.sort_unstable();
        addresses.dedup();
        Some(Answer::Names(addresses))
    }

    /// Forgets what it heard of `group`, dropped.
    pub fn forget(&self, group: u64) {
        self.groups.lock().unwrap_or_else(PoisonError::into_inner).remove(&group);
    }
}

// Unit tests of what a log node hears (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use std::time::Duration;

    use turborel_replication::service::{Answer, Refusal, Request, Status};

    use super::Followed;

    /// The status of a primary whose claim in force is `nonce`'s, at
    /// epoch 9.
    fn serving(nonce: u64) -> Status {
        Status { known: true, serving: true, epoch: 9, nonce, ..Status::default() }
    }

    /// Verifies: [EXTENSION] RULES.md D3740, D3741, D3742. A primary
    /// offers the writer each follower that asked FOLLOW within the lease,
    /// each address once, and none after it, nor one naming no address. A follower's FOLLOW is told
    /// how long since the writer asked FOLLOWERS, which grows while it is
    /// silent, and a claim not heard under yet counts as heard as the node
    /// first sees it. A writer whose claim is not in force is told it was
    /// fenced, and a member that is no primary names the one it knows.
    #[test]
    fn a_primary_offers_followers_heard_lately_and_tells_when_it_heard_the_writer() {
        let followed = Followed::new(Duration::from_millis(200));
        let follow = |holder: u64, address: &str| Request::Follow { group: 1, holder, address: address.into() };
        let asked = |nonce: u64| Request::Followers { group: 1, nonce };
        let heard = |answer: Option<Answer>| match answer {
            Some(Answer::Heard(ms)) => ms,
            other => panic!("{other:?}"),
        };
        assert!(heard(followed.answer(&follow(5, "f1:1"), (&serving(7), None))) < 100, "a new claim counts as heard");
        assert_eq!(followed.answer(&follow(6, "f2:1"), (&serving(7), None)).map(|_| ()), Some(()));
        assert_eq!(followed.answer(&follow(8, "f2:1"), (&serving(7), None)).map(|_| ()), Some(()));
        assert_eq!(followed.answer(&follow(9, ""), (&serving(7), None)).map(|_| ()), Some(()), "a standby taking no part");
        assert_eq!(followed.answer(&asked(7), (&serving(7), None)), Some(Answer::Names(vec!["f1:1".into(), "f2:1".into()])));
        std::thread::sleep(Duration::from_millis(250));
        assert!(heard(followed.answer(&follow(5, "f1:1"), (&serving(7), None))) >= 250, "the writer is silent");
        assert_eq!(followed.answer(&asked(7), (&serving(7), None)), Some(Answer::Names(vec!["f1:1".into()])), "f2 lapsed");
        assert!(heard(followed.answer(&follow(5, "f1:1"), (&serving(7), None))) < 100, "the writer asked");
        assert_eq!(followed.answer(&asked(3), (&serving(7), None)), Some(Answer::Refused(Refusal::Fenced(9))));
        let backup = Status { serving: false, ..serving(7) };
        assert_eq!(followed.answer(&follow(5, "f1:1"), (&backup, Some(2))), Some(Answer::Refused(Refusal::NotPrimary(Some(2)))));
        assert_eq!(followed.answer(&Request::Status { group: 1 }, (&serving(7), None)), None);
        followed.forget(1);
        assert!(heard(followed.answer(&follow(5, "f1:1"), (&serving(11), None))) < 100, "forgotten, then a new claim");
    }
}
