//! An append whose answer was lost is settled before the database is
//! told, done if the group took it and failed if not (RULES.md D3115).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::log::Log;
use turborel_replication::Lsn;
use turborel_replication::service::{Answer, Request};
use turborel_test_support::Scratch;

use super::{addresses, eventually, free_ports, log_node};
use crate::cluster::client::LogClient;
use crate::cluster::service_log::ServiceLog;
use crate::replication::{Ask, Asking};

/// A log node's link that loses an append once: it asks the node and
/// drops the answer of one taken if `taken`, or drops the request if not.
struct Losing {
    inner: Asking,
    armed: AtomicBool,
    taken: bool,
}

impl Ask for Losing {
    fn ask(&self, request: &Request) -> Result<Answer> {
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

/// Runs an append over three log nodes whose links lose its answer once,
/// the group taking it if `taken`. Gives what the append returned, what a
/// sync of it returned, and the records the log holds after the claim.
fn lose_once(name: &str, taken: bool) -> (Result<Lsn>, Result<()>, Vec<Vec<u8>>) {
    let scratch = Scratch::new(name);
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let nodes = addresses(&free_ports(3));
    let _running: Vec<_> = (1..=3_u32).map(|me| log_node(&scratch, &runtime, (me, &nodes))).collect();
    let wait = (Duration::from_secs(5), Duration::from_millis(20));
    let link =
        |address: &String| Arc::new(Losing { inner: Asking::new(address.clone(), None, wait.0), armed: AtomicBool::new(false), taken });
    let links: BTreeMap<u32, Arc<Losing>> = nodes.iter().map(|(id, address)| (id.0, link(address))).collect();
    let asks: BTreeMap<u32, Arc<dyn Ask>> =
        links.iter().map(|(id, link)| -> (u32, Arc<dyn Ask>) { (*id, Arc::<Losing>::clone(link)) }).collect();
    let client = Arc::new(LogClient::over(1, asks, wait));
    assert!(eventually(|| client.create().unwrap_or(false)), "the group is made");
    let log = ServiceLog::new(Arc::clone(&client));
    let epoch = log.claim(7_u64, "c1:7400").unwrap();
    links.values().for_each(|link| link.armed.store(true, Ordering::Release));
    let appended = log.append(b"the commit record");
    let synced = appended.as_ref().map_err(SqlError::clone).and_then(|at| log.sync(*at));
    (appended, synced, holds(&client, Lsn(epoch.checked_add(1_u64).unwrap())))
}

/// Verifies: [EXTENSION] RULES.md D3115. An append the group took, its
/// answer lost, is fenced by a claim taken again and found in the log
/// read through it. The database is told it done at its position, and its
/// sync is answered committed. Regression test (R-TEST-7): the append was
/// told failed, so the database rolled the transaction back while every
/// node reading the log committed it.
#[test]
fn an_append_taken_whose_answer_was_lost_is_told_done() {
    let (appended, synced, held) = lose_once("lost_taken", true);
    let at = appended.unwrap();
    synced.unwrap();
    assert_eq!(held.iter().filter(|bytes| bytes.as_slice() == b"the commit record").count(), 1_usize, "taken once");
    assert!(at > Lsn(0_u64));
}

/// Verifies: [EXTENSION] RULES.md D3115. An append the group never took,
/// its request lost, is fenced and found nowhere in the log, so the
/// database is told it failed and the record is never taken after.
#[test]
fn an_append_never_taken_is_told_failed() {
    let (appended, _, held) = lose_once("lost_never", false);
    assert!(appended.is_err_and(|e| e.msg.contains("the answer was lost")));
    assert!(!held.iter().any(|bytes| bytes.as_slice() == b"the commit record"), "never taken");
}
