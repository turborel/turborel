//! \[EXTENSION\] A connection that debugs another's session (RULES.md
//! D1030 to D1034, D1476, D1479). It holds the debugger while attached.
//! What it hears of its target is sent to its client unasked while the
//! connection waits for a request, never within a request's replies
//! (D1032).
//!
//! The connection's task waits for the client's next request and for the
//! debugger's next event at once, the event a future the database's
//! debugger wakes as it is told (`Debugger::event`). So an event that comes
//! while the client is idle is sent at once, and no thread blocks for it
//! (D1476). No worker waits on the client of a connection attached as a
//! debugger, as its wait could not hear an event (`lent.rs`). Detaching,
//! or the connection's end, lets the target go at once (D1479). The
//! requests themselves run on a worker, as any request does
//! (`requests/debugged.rs`).

use std::sync::Arc;
use std::time::Instant;

use turborel::db::Debugger;
use turborel::debugger::Event;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel_protocol::{Reply, Request};

use super::lent::Lent;
use crate::server::Services;
use crate::shown::Present;

/// \[EXTENSION\] What a connection attached as a debugger holds. Dropped,
/// as the connection detaches or ends, it detaches the debugger at once
/// (RULES.md D1479).
pub(crate) struct Debugging {
    /// The database's debugger, shared with the request a worker runs.
    pub(super) debugger: Arc<Debugger>,
}

/// A debugger's request its state does not allow (SQLSTATE TBD01), as
/// the database's debugger refuses one.
pub(super) fn refused(msg: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] {msg}")).with_state(SqlState::DEBUGGER)
}

impl Debugging {
    /// Of `debugger`, just attached.
    pub(super) fn new(debugger: Debugger) -> Debugging {
        Debugging { debugger: Arc::new(debugger) }
    }
}

impl Drop for Debugging {
    fn drop(&mut self) {
        self.debugger.detach();
    }
}

/// What a connection waiting for its client's next request hears first.
pub(super) enum Heard {
    /// The client's request, or the failure of reading it.
    Request(Result<Request>),
    /// An event of the session it debugs, sent to it.
    Event,
}

/// \[EXTENSION\] The client's next request on `lent`'s wire, waited for as
/// `Services::idle_since` says from `since`, in a transaction or not
/// (RULES.md D1032, D1476). A connection attached as a debugger may hear an
/// event of its target's first, or one already told as the request comes,
/// which goes first. The event is sent to the client, and the read is
/// dropped, as nothing of it was taken. The debugger goes once its target
/// ends or its wait fails, and the client is told Ended. Its Detach then
/// succeeds all the same (D2765).
///
/// # Errors
///
/// A write of the event failed, so the connection is gone.
pub(super) async fn heard(
    lent: &mut Lent,
    (services, present): (&Services, &Present),
    (since, in_transaction): (Instant, bool),
) -> Result<Heard> {
    let Lent { held, wire, .. } = lent;
    let receiving = services.idle_since(since, in_transaction, super::next(wire, services, present));
    let Some(debugging) = held.debugging.as_ref() else { return Ok(Heard::Request(receiving.await)) };
    let event = tokio::select! {
        biased;
        event = debugging.debugger.event() => event,
        request = receiving => return Ok(Heard::Request(request)),
    };
    let event = match event {
        Ok(Some(event @ (Event::Paused(_) | Event::TimedOut | Event::Cancelled))) => event,
        Ok(Some(Event::Ended)) | Ok(None) | Err(_) => {
            (held.debugging, held.debug_ended) = (None, true);
            Event::Ended
        }
    };
    services.idle(wire.send_now(&Reply::Event(event))).await?;
    Ok(Heard::Event)
}
