//! An append whose answer was lost is settled before the database is
//! told, done if the group took it and failed if not (RULES.md D3115).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::log::Log;
use turborel_replication::Lsn;
use turborel_replication::service::{Answer, Refusal, Request};
use turborel_test_support::Scratch;

use super::{addresses, eventually, log_node, node_ports};
use crate::cluster::client::LogClient;
use crate::cluster::service_log::ServiceLog;
use crate::replication::{Ask, Asking};

/// A log node's link that loses an append once: it asks the node and
/// drops the answer of one taken if `taken`, or drops the request if not.
struct Losing {
    inner: Asking,
    armed: AtomicBool,
    taken: bool,
    /// Whether the loss is told as the member's failure, not a lost answer.
    failed: bool,
    /// Whether a claim is refused once the append is lost, as by a group
    /// choosing its primary.
    unclaimed: AtomicBool,
}

impl Ask for Losing {
    fn ask(&self, request: &Request) -> Result<Answer> {
        if matches!(request, Request::Claim { .. }) && self.unclaimed.load(Ordering::Acquire) {
            return Err(SqlError::new(Code::Connection, "[TOOL] the member is down").with_state(SqlState::CONNECTION_FAILURE));
        }
        if !matches!(request, Request::Append { .. }) || !self.armed.load(Ordering::Acquire) {
            return self.inner.ask(request);
        }
        if self.taken {
            // Only an append the primary took has its answer lost.
            let answer = self.inner.ask(request)?;
            if !matches!(answer, Answer::Appended { .. }) {
                return Ok(answer);
            }
        }
        self.armed.store(false, Ordering::Release);
        if self.failed {
            return Ok(Answer::Refused(Refusal::Failed("[TOOL] the simulated disk failed".to_owned())));
        }
        Err(SqlError::new(Code::Connection, "[TOOL] the answer was lost").with_state(SqlState::CONNECTION_FAILURE))
    }
    fn address(&self) -> &str {
        self.inner.address()
    }
}

/// The records the log holds from `from`, as a node reads them.
fn holds(client: &LogClient, from: Lsn) -> Vec<Vec<u8>> {
    client.read(from, 1 << 20).unwrap().1.into_iter().map(|(_, bytes)| bytes).collect()
}

/// What a run of `lose_once` gives. What the append returned, what a
/// sync of it returned, what a sync of a later append returned, and the
/// records the log holds after the claim.
type Lost = (Result<Lsn>, Result<()>, Result<()>, Vec<Vec<u8>>);

/// How an append is lost.
#[derive(Clone, Copy, PartialEq)]
enum Loss {
    /// The group takes it, and its answer is lost.
    Taken,
    /// Its request is lost, so the group never takes it.
    Dropped,
    /// The group takes it, and the member answers that it failed, as one
    /// whose journal write failed and yet stands.
    Failed,
    /// The group takes it, its answer is lost, and every claim after is
    /// refused.
    Unsettled,
}

/// Runs an append over three log nodes whose links lose it once as `how`
/// tells. Another append follows it, and its sync.
fn lose_once(name: &str, how: Loss) -> Lost {
    let (taken, unclaimed, failed) = (how != Loss::Dropped, how == Loss::Unsettled, how == Loss::Failed);
    let scratch = Scratch::new(name);
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let nodes = addresses(&node_ports(3));
    let _running: Vec<_> = (1..=3_u32).map(|me| log_node(&scratch, &runtime, (me, &nodes))).collect();
    let wait = (Duration::from_secs(2), Duration::from_millis(20));
    let losing = |address: &String| {
        let inner = Asking::new(address.clone(), None, wait.0);
        Arc::new(Losing { inner, armed: AtomicBool::new(false), taken, failed, unclaimed: AtomicBool::new(false) })
    };
    let links: BTreeMap<u32, Arc<Losing>> = nodes.iter().map(|(id, address)| (id.0, losing(address))).collect();
    let asks: BTreeMap<u32, Arc<dyn Ask>> =
        links.iter().map(|(id, link)| -> (u32, Arc<dyn Ask>) { (*id, Arc::<Losing>::clone(link)) }).collect();
    let client = Arc::new(LogClient::over(1, asks, wait));
    assert!(eventually(|| client.create().unwrap_or(false)), "the group is made");
    let log = ServiceLog::new(Arc::clone(&client));
    let epoch = log.claim(7_u64, ("c1:7400", "")).unwrap();
    for each in links.values() {
        each.armed.store(true, Ordering::Release);
        each.unclaimed.store(unclaimed, Ordering::Release);
    }
    let appended = log.append(b"the commit record");
    for each in links.values() {
        each.armed.store(false, Ordering::Release);
    }
    let synced = appended.as_ref().map_err(SqlError::clone).and_then(|at| log.sync(*at));
    let later = log.append(b"a later commit record").and_then(|at| log.sync(at));
    (appended, synced, later, holds(&client, Lsn(epoch.checked_add(1_u64).unwrap())))
}

/// Verifies: [EXTENSION] RULES.md D3115. An append the group took, its
/// answer lost, is fenced by a claim taken again and found in the log
/// read through it. The database is told it done at its position, and its
/// sync is answered committed. Regression test (R-TEST-7): the append was
/// told failed, so the database rolled the transaction back while every
/// node reading the log committed it.
#[test]
fn an_append_taken_whose_answer_was_lost_is_told_done() {
    let (appended, synced, later, held) = lose_once("lost_taken", Loss::Taken);
    let at = appended.unwrap();
    synced.unwrap();
    later.unwrap();
    assert_eq!(held.iter().filter(|bytes| bytes.as_slice() == b"the commit record").count(), 1_usize, "taken once");
    assert!(at > Lsn(0_u64));
}

/// Verifies: [EXTENSION] RULES.md D3115. An append the group never took,
/// its request lost, is fenced and found nowhere in the log, so the
/// database is told it failed and the record is never taken after.
#[test]
fn an_append_never_taken_is_told_failed() {
    let (appended, _, later, held) = lose_once("lost_never", Loss::Dropped);
    later.unwrap();
    assert!(appended.is_err_and(|e| e.msg.contains("the answer was lost")));
    assert!(!held.iter().any(|bytes| bytes.as_slice() == b"the commit record"), "never taken");
}

/// Verifies: [EXTENSION] RULES.md D3115. An append whose answer was lost
/// and which cannot be fenced, as every claim is refused, is in doubt. It
/// is told done, and its sync and the sync of every later append fail in
/// doubt, so the database refuses changes rather than roll back a
/// transaction the log may commit.
#[test]
fn an_append_that_cannot_be_settled_leaves_every_later_sync_in_doubt() {
    let (appended, synced, later, _) = lose_once("lost_unsettled", Loss::Unsettled);
    appended.unwrap();
    assert!(synced.is_err_and(|e| e.msg.contains("in doubt") && e.state == Some(SqlState::CONNECTION_FAILURE)));
    assert!(later.is_err_and(|e| e.msg.contains("could not be settled")), "a later sync is in doubt too");
}

/// Verifies: [EXTENSION] RULES.md D3115. An append the group took whose
/// member answered that it failed, as one whose journal write failed and
/// yet stands, is settled as a lost answer is, and told done. Regression
/// test (R-TEST-7): the failure was told to the database, which rolled
/// back a transaction the log committed, and the client made its schema
/// again.
#[test]
fn an_append_a_member_failed_part_way_is_settled() {
    let (appended, synced, later, held) = lose_once("lost_failed", Loss::Failed);
    appended.unwrap();
    synced.unwrap();
    later.unwrap();
    assert_eq!(held.iter().filter(|bytes| bytes.as_slice() == b"the commit record").count(), 1_usize, "taken once");
}
