//! \[EXTENSION\] The links of a query's parts between the members of a
//! replica group (RULES.md D1515). A node gathering a part opens a
//! connection to a member's REPLICATION.LISTEN for it, as its replication
//! links are made, secured by the same mutual TLS, so only a member of the
//! group's authorities is ever asked one or asks. It begins with a hello
//! naming this protocol, its version and the member asking. It then
//! carries the core's messages of the part (`turborel::parts::wire`), each
//! in a frame as the replication link's are, both ways, and ends as either
//! side closes it.
//!
//! A side with nothing to send sends an empty frame each heartbeat of the
//! consensus, and a side that hears nothing for a view timeout gives the
//! link up as lost, as a backup gives up a primary it does not hear. So a
//! member partitioned away or stopped mid part is found lost within the
//! time the group itself takes to find it, and its morsels are read by
//! the node that asked (RULES.md D1519). A member asked a part serves it
//! on a blocking thread, as the asking session's authorization identifier
//! (`Database::serve_part`).

use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::runtime::Handle;
use tokio::sync::mpsc as queue;
use tokio::task::JoinHandle;
use turborel::db::Database;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::parts::{Member, PartLink, Spreader};
use turborel_replication::{ReplicaId, VrOptions};

use super::net::{TcpTransport, read_frame, write_frame};
use super::shown::Links;

/// \[DESIGN\] What a connection carrying a part begins with, the name of
/// this protocol and its version, before the asking member's number.
pub(super) const HELLO: &[u8; 8] = b"TBPART\0\x01";

/// \[DESIGN\] How a part's link is kept alive, from the consensus's ticks.
/// An empty frame goes each heartbeat, a link silent for a view timeout is
/// lost, and a member waits a heartbeat and a tick to have applied through
/// a part's snapshot, the longest a backup takes to hear of a commit and
/// apply it.
#[derive(Clone, Copy)]
pub(super) struct Timing {
    beat: Duration,
    lost: Duration,
    catch_up: Duration,
}

impl Timing {
    /// The timing of a group ticking every `tick`.
    pub(super) fn of(tick: Duration) -> Timing {
        let options = VrOptions::default();
        let ticks = |n: u64| tick.saturating_mul(u32::try_from(n).unwrap_or(u32::MAX));
        let beat = ticks(options.heartbeat_ticks);
        Timing { beat, lost: ticks(options.view_timeout_ticks), catch_up: beat.saturating_add(tick) }
    }
}

/// The error of a part's link lost (SQLCODE -919).
fn lost(why: &str) -> SqlError {
    SqlError::new(Code::Connection, format!("[EXTENSION] a part's link was lost: {why}")).with_state(SqlState::CONNECTION_FAILURE)
}

/// \[EXTENSION\] A node's spreader. It offers the members whose
/// replication link is up, and opens a part's link to one through the
/// transport.
pub(super) struct Parts {
    transport: Arc<TcpTransport>,
    links: Arc<Links>,
    runtime: Handle,
    timing: Timing,
}

impl Parts {
    /// The spreader of the node of `transport`, whose links `links` keep,
    /// its links run on `runtime`.
    pub(super) fn new(transport: Arc<TcpTransport>, links: Arc<Links>, runtime: Handle, timing: Timing) -> Parts {
        Parts { transport, links, runtime, timing }
    }
}

impl Spreader for Parts {
    fn members(&self) -> Vec<Member> {
        let me = self.transport.me();
        self.links.up_members().into_iter().filter(|m| *m != me).map(|m| Member { id: m.0 }).collect()
    }

    fn open(&self, member: Member) -> Result<Box<dyn PartLink>> {
        let transport = Arc::clone(&self.transport);
        let stream = self.runtime.block_on(async move { transport.connect_part(ReplicaId(member.id)).await }).map_err(|why| lost(&why))?;
        Ok(Box::new(Wire::over(stream, &self.runtime, self.timing)))
    }
}

/// \[EXTENSION\] A part's link over a connection, its frames read and
/// written by tasks of the runtime and handed over through queues.
struct Wire {
    out: queue::UnboundedSender<Vec<u8>>,
    heard: Mutex<mpsc::Receiver<std::result::Result<Vec<u8>, String>>>,
    tasks: [JoinHandle<()>; 2],
}

impl Wire {
    /// The link over `stream`, kept alive as `timing` says.
    fn over<S: AsyncRead + AsyncWrite + Send + 'static>(stream: S, runtime: &Handle, timing: Timing) -> Wire {
        let (mut reading, mut writing) = tokio::io::split(stream);
        let (out, mut sent) = queue::unbounded_channel::<Vec<u8>>();
        let (tell, heard) = mpsc::channel();
        let writer = runtime.spawn(async move {
            loop {
                let frame = match tokio::time::timeout(timing.beat, sent.recv()).await {
                    Ok(Some(frame)) => frame,
                    Ok(None) => return,
                    // Nothing to send this beat, so an empty frame says the
                    // link is alive.
                    Err(_) => Vec::new(),
                };
                if write_frame(&mut writing, &frame).await.is_err() {
                    return;
                }
            }
        });
        let reader = runtime.spawn(async move {
            loop {
                let frame = match tokio::time::timeout(timing.lost, read_frame(&mut reading)).await {
                    Ok(Ok(frame)) => Ok(frame),
                    Ok(Err(e)) => Err(e.to_string()),
                    Err(_) => Err(format!("nothing heard for {:?}", timing.lost)),
                };
                let ended = frame.is_err();
                if frame.as_ref().is_ok_and(Vec::is_empty) {
                    continue;
                }
                if tell.send(frame).is_err() || ended {
                    return;
                }
            }
        });
        Wire { out, heard: Mutex::new(heard), tasks: [writer, reader] }
    }
}

impl PartLink for Wire {
    fn send(&self, message: Vec<u8>) -> Result<()> {
        self.out.send(message).map_err(|_| lost("the connection closed"))
    }

    fn recv(&self, wait: Duration) -> Result<Option<Vec<u8>>> {
        let heard = self.heard.lock().unwrap_or_else(PoisonError::into_inner);
        match heard.recv_timeout(wait) {
            Ok(Ok(message)) => Ok(Some(message)),
            Ok(Err(why)) => Err(lost(&why)),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(lost("the connection closed")),
        }
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// \[EXTENSION\] Serves the part `stream` carries, asked by a member, on
/// a blocking thread of the runtime, as `db` serves it, until either side
/// ends it.
pub(super) async fn serve<S: AsyncRead + AsyncWrite + Send + 'static>(stream: S, db: Database, timing: Timing) {
    let wire: Arc<dyn PartLink> = Arc::new(Wire::over(stream, &Handle::current(), timing));
    let served = tokio::task::spawn_blocking(move || db.serve_part(&wire, timing.catch_up));
    drop(served.await);
}
