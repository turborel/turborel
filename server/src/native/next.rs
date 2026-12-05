//! A client's next request, once it is authenticated. It is work for a
//! worker, or what the connection's task does itself. Ping is answered
//! here, with no worker (RULES.md D189). Reset and ChangeUser renew the
//! session (`native/renew.rs`). A request of a capability the client was
//! not granted is a connection failure (D185), as a client never sends
//! one.

use std::sync::Arc;
use std::time::Instant;

use turborel::db::Orientation;
use turborel::error::Result;
use turborel_protocol::capability::{
    CHANGE_USER, COLUMNS, COPY, CURSORS, DEBUGGER, DESCRIBE, MULTI_STATEMENT, PING, QUERY_ATTRIBUTES, RESET, SCROLL,
};
use turborel_protocol::{Attributes, Capabilities, Reply, Request, broken};

use super::debugging::{Heard, heard};
use super::lent::{self, Lent};
use super::requests::Work;
use super::wire::Wire;
use crate::server::Services;
use crate::shown::Present;

/// What the connection's task is asked next.
pub(super) enum Next {
    /// Work for a worker.
    Work(Work),
    /// The session's end.
    Terminate,
    /// The session back to its state at login (RULES.md D189).
    Reset,
    /// The connection authenticated again, as `user`, by `mechanism`, with
    /// first bytes `initial`, its new session setting `role` if named
    /// (RULES.md D2606).
    ChangeUser { user: String, mechanism: String, initial: Vec<u8>, role: Option<String> },
}

/// `attributes`, as a request carries them, none if empty.
fn carried(attributes: Attributes) -> Option<Arc<Attributes>> {
    (!attributes.is_empty()).then(|| Arc::new(attributes))
}

/// The capabilities `request` needs, up to three, each if it uses it.
fn needs(request: &Request) -> [Option<&'static str>; 3] {
    let one = |name| [Some(name), None, None];
    let numbered = |cursor: u32| (cursor != 0).then_some(CURSORS);
    match request {
        Request::Query { attributes, multi, .. } => {
            [(!attributes.is_empty()).then_some(QUERY_ATTRIBUTES), multi.then_some(MULTI_STATEMENT), None]
        }
        Request::Execute { attributes, cursor, scroll, .. } => {
            [(!attributes.is_empty()).then_some(QUERY_ATTRIBUTES), numbered(*cursor), scroll.then_some(SCROLL)]
        }
        Request::Fetch { cursor, orientation, .. } => [numbered(*cursor), (*orientation != Orientation::Next).then_some(SCROLL), None],
        Request::Close { cursor, .. } => [numbered(*cursor), None, None],
        Request::Describe(_) => one(DESCRIBE),
        Request::Ping => one(PING),
        Request::Reset => one(RESET),
        Request::ChangeUser { .. } => one(CHANGE_USER),
        Request::CopyIn { .. } | Request::CopyData(_) | Request::CopyEnd { .. } => one(COPY),
        Request::CopyColumns(_) => [Some(COPY), Some(COLUMNS), None],
        Request::Debug(_) => one(DEBUGGER),
        Request::Hello { .. }
        | Request::Answer(_)
        | Request::Prepare { .. }
        | Request::Deallocate { .. }
        | Request::Lob(_)
        | Request::Cancel(_)
        | Request::Terminate => [None, None, None],
    }
}

/// What `request` asks, of a client granted `granted`. It is none for
/// Ping, which the caller answers.
///
/// # Errors
///
/// A connection failure, for a request of a capability not granted, or
/// one that comes only before the client is authenticated.
pub(super) fn next_of(request: Request, granted: Capabilities) -> Result<Option<Next>> {
    if let Some(name) = needs(&request).into_iter().flatten().find(|name| !granted.has(name)) {
        return Err(broken(format!("[DESIGN] a request of {name}, which the client was not granted")));
    }
    Ok(Some(Next::Work(match request {
        Request::Query { sql, ends, attributes, multi } => Work::Query { sql, ends, attributes: carried(attributes), multi },
        Request::Prepare { statement, sql } => Work::Prepare(statement, sql),
        Request::Execute { statement, cursor, values, rows, ends, attributes, scroll } => {
            Work::Execute { at: (statement, cursor), values, rows, ends, attributes: carried(attributes), scroll }
        }
        Request::Fetch { statement, cursor, rows, orientation } => Work::Fetch((statement, cursor), (rows, orientation)),
        Request::Close { statement, cursor } => Work::Close((statement, cursor)),
        Request::Deallocate { statement } => Work::Deallocate(statement),
        Request::Lob(request) => Work::Lob(request),
        Request::Describe(what) => Work::Describe(what),
        Request::CopyIn { table, columns, ends } => Work::CopyIn { table, columns, ends },
        Request::CopyData(rows) => Work::CopyData(rows),
        Request::CopyColumns(lanes) => Work::CopyColumns(lanes),
        Request::CopyEnd { abandon } => Work::CopyEnd(abandon),
        Request::Debug(request) => Work::Debug(request),
        Request::Ping => return Ok(None),
        Request::Terminate => return Ok(Some(Next::Terminate)),
        Request::Reset => return Ok(Some(Next::Reset)),
        Request::ChangeUser { user, mechanism, initial, role } => return Ok(Some(Next::ChangeUser { user, mechanism, initial, role })),
        Request::Hello { .. } | Request::Answer(_) => return Err(broken("[DESIGN] a connection is authenticated once")),
        Request::Cancel(_) => return Err(broken("[DESIGN] a Cancel is a connection's first and only message")),
    })))
}

/// The work `request` asks of a worker, of a client granted `granted`. It
/// is none for anything else, or for a request in error, which is left for
/// the connection's task (`Lent::next`).
pub(super) fn work_of(request: Request, granted: Capabilities) -> Option<Work> {
    match next_of(request, granted) {
        Ok(Some(Next::Work(work))) => Some(work),
        Ok(Some(Next::Terminate | Next::Reset | Next::ChangeUser { .. }) | None) | Err(_) => None,
    }
}

/// The client's next request on `wire`, unless its operator ends the
/// connection (`present`) or the server stops (`stopping`) first. The end
/// is looked at again once a request is read. Within one poll it may land
/// after its wait is polled and before the read, and the request its
/// client sent after it is then refused all the same. Once `Operator::end`
/// returns, the connection runs no request more (RULES.md D42).
///
/// # Errors
///
/// The connection ended, the server is stopping, or the read failed.
pub(super) async fn received(wire: &mut Wire, present: &Present, stopping: impl Future<Output = ()>) -> Result<Request> {
    let request = tokio::select! {
        biased;
        () = present.ended() => Err(super::ended()),
        () = stopping => Err(broken("[DESIGN] the server is stopping")),
        request = wire.receive() => request,
    };
    if present.is_ended() {
        return Err(super::ended());
    }
    request
}

/// What the client asks next, each Ping answered meanwhile. It is waited
/// for SERVER.IDLE_TIMEOUT_MS, and SERVER.IDLE_IN_TRANSACTION_TIMEOUT_MS
/// too while the session's transaction is active. The wait counts from when
/// the worker that gave the client back began to wait on it
/// (`Lent::idle_since`). The client is fast if it came within
/// `lent::WAITED` (`Lent::fast`).
///
/// It is refused with SQLSTATE 08006 if the session's database was opened
/// again since the session began, and 08T02 while it is being opened again
/// (RULES.md D1413, D2918). It is refused with 28000 if the session is `user`'s
/// and the user has been dropped since it logged in, and with 08T01 once
/// its node's operator holds the database REFUSED (RULES.md D2486).
pub(super) async fn next_work(lent: &mut Lent, (services, present): (&Services, &Present), user: Option<&str>) -> Result<Next> {
    loop {
        let began = Instant::now();
        // The wait of the worker that gave the client back counts as idle.
        let since = lent.idle_since.take().unwrap_or(began);
        let in_transaction = lent.held.session.transaction().is_some();
        let Heard::Request(request) = heard(lent, (services, present), (since, in_transaction)).await? else { continue };
        lent.fast = began.elapsed() < lent::WAITED;
        let Some(next) = next_of(request?, lent.held.granted)? else {
            services.idle(lent.wire.send_now(&Reply::Pong)).await?;
            continue;
        };
        lent.held.arrived();
        // A database opened again under the session holds its user only as
        // it holds it now. The session is so refused as a connection lost
        // (SQLSTATE class 08), not as of a user dropped (RULES.md D1413).
        lent.held.session.check_service()?;
        // [EXTENSION] Ended, told 08T01, once the database is held REFUSED (RULES.md D2486).
        lent.held.session.held_out().map_or(Ok(()), Err)?;
        let Some(name) = user else { return Ok(next) };
        if services.database().is_user(name)? {
            return Ok(next);
        }
        return Err(super::refused(format!("[DESIGN] the user {name} was dropped: its connections end")));
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::task::{Context, Poll};

    use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};
    use turborel::value::types::TypeRegistry;

    use super::*;
    use crate::auth::Peer;
    use crate::shown::{Operator, Shown};
    use crate::transport::Transport;

    /// A pipe's end that, as it is next read once `armed` holds a
    /// connection's ID, has `operator` end that connection first, so the
    /// end lands after its wait was polled, as the read begins.
    struct EndedAsRead {
        pipe: DuplexStream,
        operator: Operator,
        armed: Arc<AtomicU64>,
    }

    impl AsyncRead for EndedAsRead {
        fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
            let this = self.get_mut();
            let id = this.armed.swap(0, Ordering::Relaxed);
            if id != 0 {
                assert!(this.operator.end(id));
            }
            Pin::new(&mut this.pipe).poll_read(cx, buf)
        }
    }

    impl AsyncWrite for EndedAsRead {
        fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
            Pin::new(&mut self.get_mut().pipe).poll_write(cx, buf)
        }

        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.get_mut().pipe).poll_flush(cx)
        }

        fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.get_mut().pipe).poll_shutdown(cx)
        }
    }

    impl Transport for EndedAsRead {}

    /// Verifies: [DESIGN] RULES.md D42. A request read once its operator
    /// ended the connection is refused (SQLSTATE 08006), though the end
    /// came only after its wait was polled, as the read began. One read
    /// before any end is taken.
    ///
    /// Regression test (R-TEST-7). The end was heard only through its
    /// wait, polled before the read, so an end landing between the two let
    /// the request its client sent after it run.
    #[test]
    fn a_request_read_once_the_connection_is_ended_is_refused() {
        let shown = Arc::new(Shown::default());
        let operator = Operator::of(&shown);
        let (present, _row) = shown.connected(&Peer::local());
        let id = operator.connections().first().map(|(id, _)| *id).unwrap();
        let (near, mut far) = tokio::io::duplex(1024);
        let armed = Arc::new(AtomicU64::new(0));
        let ending = EndedAsRead { pipe: near, operator, armed: Arc::clone(&armed) };
        let mut wire = Wire::new(Box::new(ending), 1024, TypeRegistry::default());
        let mut query = Vec::new();
        Request::Query { sql: "VALUES 1".into(), ends: false, attributes: Vec::new(), multi: false }.encode(&mut query);
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        runtime.block_on(async {
            far.write_all(&query).await.unwrap();
            let taken = received(&mut wire, &present, std::future::pending()).await;
            assert!(matches!(taken, Ok(Request::Query { .. })), "not ended: {taken:?}");
            armed.store(id, Ordering::Relaxed);
            far.write_all(&query).await.unwrap();
            let refused = received(&mut wire, &present, std::future::pending()).await.unwrap_err();
            assert_eq!(refused.sqlstate(), turborel::error::SqlState::CONNECTION_FAILURE, "{refused:?}");
            assert!(refused.msg.contains("operator ended the connection"), "{}", refused.msg);
        });
    }

    /// Verifies: [DESIGN] RULES.md D185. A request of a capability not
    /// granted fails the connection, and one granted is taken. Ping is the
    /// task's to answer, and Reset the task's to do, never a worker's.
    #[test]
    fn a_request_needs_what_it_uses_granted() {
        let query = |multi| Request::Query { sql: "VALUES 1".into(), ends: false, attributes: Vec::new(), multi };
        assert!(next_of(query(true), Capabilities::NONE).is_err(), "multi not granted");
        assert!(matches!(next_of(query(true), Capabilities::of(&[MULTI_STATEMENT])), Ok(Some(Next::Work(_)))));
        assert!(matches!(next_of(query(false), Capabilities::NONE), Ok(Some(Next::Work(_)))));
        let fetch = Request::Fetch { statement: 1, cursor: 2, rows: 0, orientation: turborel::db::Orientation::Next };
        assert!(next_of(fetch, Capabilities::NONE).is_err(), "a numbered cursor not granted");
        assert!(matches!(next_of(Request::Ping, Capabilities::of(&[PING])), Ok(None)));
        assert!(next_of(Request::Ping, Capabilities::NONE).is_err());
        assert!(work_of(Request::Reset, Capabilities::all()).is_none());
        assert!(work_of(Request::Terminate, Capabilities::all()).is_none());
    }

    /// Verifies: [EXTENSION] RULES.md D3533, D185. An Execute that opens its
    /// cursor scrollable, and a Fetch of an orientation other than NEXT,
    /// need `scroll` granted, and fail the connection without it. One that
    /// does neither is the protocol's first form, taken with nothing
    /// granted.
    #[test]
    fn scrolling_needs_scroll_granted() {
        let execute =
            |scroll| Request::Execute { statement: 1, cursor: 0, values: Vec::new(), rows: 0, ends: false, attributes: Vec::new(), scroll };
        let fetch = |orientation| Request::Fetch { statement: 1, cursor: 0, rows: 1, orientation };
        let taken = |request, granted: &[&str]| matches!(next_of(request, Capabilities::of(granted)), Ok(Some(Next::Work(_))));
        assert!(next_of(execute(true), Capabilities::NONE).is_err(), "scroll not granted");
        assert!(taken(execute(true), &[SCROLL]));
        assert!(taken(execute(false), &[]), "the first form");
        assert!(next_of(fetch(Orientation::Prior), Capabilities::NONE).is_err(), "scroll not granted");
        assert!(taken(fetch(Orientation::Absolute(-1)), &[SCROLL]));
        assert!(taken(fetch(Orientation::Next), &[]), "the first form");
    }

    /// Verifies: [DESIGN] RULES.md D1148, D185. CopyColumns needs `columns`
    /// granted as well as `copy`. With either alone it fails the
    /// connection, and with both it is a copy's work.
    #[test]
    fn copy_columns_needs_columns_and_copy() {
        let lanes = || Request::CopyColumns(turborel::storage::lanes::Lanes::default());
        assert!(next_of(lanes(), Capabilities::of(&[COPY])).is_err(), "columns not granted");
        assert!(next_of(lanes(), Capabilities::of(&[COLUMNS])).is_err(), "copy not granted");
        let work = work_of(lanes(), Capabilities::of(&[COPY, COLUMNS]));
        assert!(matches!(work, Some(Work::CopyColumns(_))));
    }
}
