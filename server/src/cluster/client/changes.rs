//! \[EXTENSION\] A client's changes of the groups themselves: a group made
//! at a base (RULES.md D3601) and a group dropped (RULES.md D3603). Each
//! is asked of every log node, as each holds a member, and none is asked
//! again of one node once it answered. A creation whose link failed is
//! asked again, as one taken already is done.

use turborel::error::Result;
use turborel_replication::Lsn;
use turborel_replication::service::{Answer, Request};

use super::super::clock::passed;
use super::{LogClient, unexpected};
use crate::replication::Ask;

impl LogClient {
    /// \[EXTENSION\] Makes the group, if every log node answers that it
    /// holds none, its log beginning after `base`, at the first position
    /// if it is 0. One that holds it, or one not answering, leaves it to be
    /// made by recovery or by a later call, so a node that lost its files
    /// never makes a group anew that others hold (RULES.md D3101, D3601).
    /// Returns whether the group is held now by some node.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if a node refuses to make it.
    pub fn create_at(&self, base: Lsn) -> Result<bool> {
        let statuses = self.statuses();
        if statuses.values().any(|s| s.as_ref().is_ok_and(|s| s.known)) {
            return Ok(true);
        }
        if statuses.values().any(Result::is_err) {
            return Ok(false);
        }
        // A creation at the first position is asked as before bases were,
        // so a log node of an earlier build makes it too.
        let request = if base == Lsn(0) { Request::Create { group: self.group } } else { Request::CreateAt { group: self.group, base } };
        for (id, asking) in &self.nodes {
            let answer = self.made_at(&**asking, &request)?;
            if answer != Answer::Done {
                return Err(unexpected(&format!("log node {id}'s creation"), &answer));
            }
        }
        Ok(true)
    }

    /// The answer of the node `asking` to the creation `request`, asked
    /// again after its link fails as a status is, within the wait and a
    /// tick apart. A creation asked again does nothing more, as a node that
    /// holds the group answers it done, so one whose answer was lost is
    /// asked again. It is asked again at least once, as a link that waited
    /// its whole wait for a slow answer spent the client's wait with it
    /// (RULES.md D3102).
    fn made_at(&self, asking: &dyn Ask, request: &Request) -> Result<Answer> {
        let (clock, wait, tick) = self.timing();
        let began = clock.now();
        let mut tries = 0_u32;
        loop {
            tries = tries.saturating_add(1);
            match asking.ask(request) {
                Ok(answer) => return Ok(answer),
                Err(e) if tries > 1 && passed(clock, began, wait) => return Err(e),
                Err(_) => clock.sleep(tick),
            }
        }
    }

    /// \[EXTENSION\] Drops the group at every log node (RULES.md D3603).
    /// Returns whether every one answered that it holds it no more; one
    /// not answering leaves the drop to be asked again.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if a node answering refuses it.
    pub fn drop_group(&self) -> Result<bool> {
        let request = Request::Drop { group: self.group };
        let mut all = true;
        for (id, asking) in &self.nodes {
            match asking.ask(&request) {
                Ok(Answer::Done) => {}
                Ok(answer) => return Err(unexpected(&format!("log node {id}'s drop"), &answer)),
                Err(_) => all = false,
            }
        }
        Ok(all)
    }

    /// \[EXTENSION\] Whether every log node answers and none holds the
    /// group, so the range was dropped or never made (RULES.md D3605). A
    /// node that does not answer, or one that holds it, leaves it standing,
    /// as a node behind or cut off is no word that it is gone.
    pub fn held_by_none(&self) -> bool {
        self.statuses().values().all(|s| s.as_ref().is_ok_and(|s| !s.known))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    use turborel::error::{Code, Result, SqlError};
    use turborel_replication::service::{Answer, Request, Status};

    use super::super::LogClient;
    use crate::replication::Ask;

    /// A log node that holds no group, whose link fails the first
    /// creation asked of it, as one whose answer came too late.
    struct Slow {
        creations: AtomicU32,
    }

    impl Ask for Slow {
        fn ask(&self, request: &Request) -> Result<Answer> {
            if let Request::Status { .. } = request {
                let lsn = turborel_replication::Lsn(0);
                let status = Status {
                    known: false,
                    serving: false,
                    committed: lsn,
                    epoch: 0,
                    leader: String::new(),
                    link: String::new(),
                    nonce: 0,
                    floor: lsn,
                };
                return Ok(Answer::Status(status));
            }
            if self.creations.fetch_add(1, Ordering::AcqRel) == 0 {
                return Err(SqlError::new(Code::Connection, "the answer came too late"));
            }
            Ok(Answer::Done)
        }
        fn address(&self) -> &'static str {
            "slow:1"
        }
    }

    /// Verifies: [EXTENSION] RULES.md D3102, D3601. A creation whose link
    /// failed is asked of that node again, even once the wait is spent, as
    /// a node holding the group answers it done. So the group is made.
    #[test]
    fn a_creation_whose_link_failed_is_asked_again() {
        let slow = Arc::new(Slow { creations: AtomicU32::new(0) });
        let asked: Arc<dyn Ask> = Arc::<Slow>::clone(&slow);
        let nodes = BTreeMap::from([(1_u32, asked)]);
        let client = LogClient::over(1, nodes, (Duration::ZERO, Duration::from_millis(1)));
        assert!(client.create().unwrap(), "made");
        assert_eq!(slow.creations.load(Ordering::Acquire), 2, "asked twice");
    }
}
