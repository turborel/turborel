//! A connection's messages, framed. Requests are read and replies written
//! here. The wire is lent with the session to the worker running a request
//! (`native/lent.rs`). The worker reads and writes it apart from the
//! runtime where its transport allows (`Transport::direct`), and waits so
//! for a fast client's next request. The connection's task reads and writes
//! it through the runtime, which takes the transport back from the thread
//! as it does.
//!
//! What the client sends is taken into memory as its bytes arrive, never
//! reserved whole as a header declares it (RULES.md D233). A client that
//! declares a long body and sends little of it so holds little, and a
//! connection holds `INBOX` bytes between requests.
//!
//! Once a client is granted `compression` (RULES.md D196), each frame
//! sent of at least SERVER.COMPRESSION_MIN_BYTES is compressed where that
//! makes it shorter, and a compressed frame received is inflated, to at
//! most SERVER.MAX_MESSAGE_BYTES, before it is read. An Error sent carries
//! its diagnostics only to a client granted `diagnostics` (D186).

use std::io::ErrorKind;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use turborel::error::{Result, SqlError};
use turborel::value::types::TypeRegistry;
use turborel_protocol::compress::{COMPRESSED, compress_frames, decompress};
use turborel_protocol::{Failure, HEADER, Reply, Request, broken};

use crate::transport::Transport;

/// \[DESIGN\] The bytes a connection holds for what its client sends. The
/// inbox grows past them for a longer request, by at most `RESERVED` at a
/// time as its bytes arrive, and shrinks back once it is taken.
const INBOX: usize = 8 * 1024;
/// \[DESIGN\] The most the inbox grows by at a time (`INBOX`).
const RESERVED: usize = 64 * 1024;
/// \[DESIGN\] The bytes taken at a time from a refused client until it
/// closes (`Wire::close_refusing`). They are thrown away, so few are taken.
const DRAINED: usize = 1024;

/// A connection's messages.
pub(super) struct Wire {
    transport: Box<dyn Transport>,
    /// What the client has sent and is not taken yet, `inbox[start..end]`.
    inbox: Vec<u8>,
    start: usize,
    end: usize,
    max_body: u32,
    /// The types beyond the standard a request's values may be of.
    types: TypeRegistry,
    /// The replies encoded last, and how many of their bytes are sent.
    out: Vec<u8>,
    sent: usize,
    /// What the client was granted of the wire's own. It is the shortest
    /// frame compressed, if it was granted `compression`, and whether an
    /// Error carries diagnostics.
    compress: Option<usize>,
    diagnostics: bool,
    /// Whether the inbox holds what the client sent and is not taken yet,
    /// as the connection's watch is told (`transport/watch.rs`).
    ahead: Arc<AtomicBool>,
}

/// A whole request in the inbox, as `Wire::arrived` finds it.
pub(super) enum Arrived<T> {
    /// Taken, as asked.
    Taken(T),
    /// Left, as it was not asked for or is malformed. A malformed one's
    /// failure comes in its turn, from `Wire::receive`.
    Left,
    /// None is whole yet.
    Awaited,
}

/// The connection failed receiving, for `why`.
fn cannot_receive(why: &dyn std::fmt::Display) -> SqlError {
    broken(format!("[DESIGN] cannot receive: {why}"))
}

/// The connection failed sending, for `why`.
fn cannot_send(why: &dyn std::fmt::Display) -> SqlError {
    broken(format!("[DESIGN] cannot send: {why}"))
}

/// Whether `e` says nothing is there yet, as nothing came or the wait for
/// it ran out.
fn nothing_yet(e: &std::io::Error) -> bool {
    matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

/// The client closed the connection, within a message if part of one had
/// come.
fn closed(within_message: bool) -> SqlError {
    if within_message {
        return cannot_receive(&"the connection closed within a message");
    }
    cannot_receive(&"the client closed the connection")
}

/// `reply` as it is sent. The diagnostics of an Error, a Notice or each
/// condition a Complete carries are left out unless the client was granted
/// them (`diagnostics`, RULES.md D186), so every condition reads alike.
fn told(reply: &Reply, diagnostics: bool) -> std::borrow::Cow<'_, Reply> {
    use std::borrow::Cow;
    match (reply, diagnostics) {
        (Reply::Error(f), false) => Cow::Owned(Reply::Error(f.clone().plain())),
        (Reply::Notice(n), false) => {
            Cow::Owned(Reply::Notice(turborel_protocol::Notice { diagnostics: turborel_protocol::Diagnostics::default(), ..n.clone() }))
        }
        (Reply::Complete(c), false) => {
            if c.conditions.is_empty() {
                return Cow::Borrowed(reply);
            }
            let conditions = c.conditions.iter().map(|f| f.clone().plain()).collect();
            Cow::Owned(Reply::Complete(turborel_protocol::Completed { conditions, ..c.clone() }))
        }
        (Reply::Error(_) | Reply::Notice(_) | Reply::Complete(_), true)
        | (
            Reply::Challenge(_)
            | Reply::Ready { .. }
            | Reply::Prepared { .. }
            | Reply::Description(_)
            | Reply::Rows(_)
            | Reply::Suspended
            | Reply::Lob(_)
            | Reply::Status { .. }
            | Reply::Pong
            | Reply::Debug(_)
            | Reply::Event(_),
            _,
        ) => Cow::Borrowed(reply),
    }
}

impl Wire {
    /// The messages of `transport`, its requests of at most `max_body`
    /// bytes and its replies.
    pub(super) fn new(transport: Box<dyn Transport>, max_body: u32, types: TypeRegistry) -> Wire {
        let (out, compress, diagnostics) = (Vec::new(), None, false);
        let ahead = Arc::new(AtomicBool::new(false));
        Wire { transport, inbox: vec![0; INBOX], start: 0, end: 0, max_body, types, out, sent: 0, compress, diagnostics, ahead }
    }

    /// Compresses each frame sent of at least `threshold` bytes from now
    /// on, none if `None`, and inflates those received. It sends Errors
    /// with their diagnostics if `diagnostics`.
    pub(super) fn grant(&mut self, compress: Option<usize>, diagnostics: bool) {
        (self.compress, self.diagnostics) = (compress, diagnostics);
    }

    /// Takes requests of at most `max_body` bytes, of the `types` of the database logged in to, from now on.
    pub(super) fn admit(&mut self, max_body: u32, types: TypeRegistry) {
        (self.max_body, self.types) = (max_body, types);
    }

    /// A watch on its peer, if its transport has one (RULES.md D335).
    pub(super) fn watch(&self) -> Option<crate::transport::Watch> {
        self.transport.watch().map(|w| w.told(Arc::clone(&self.ahead)))
    }

    /// Tells the watch whether the inbox holds what the client sent and
    /// is not taken yet.
    fn note_ahead(&self) {
        self.ahead.store(self.start < self.end, Ordering::Release);
    }

    /// Whether a thread can read and write it apart from the runtime.
    pub(super) fn is_direct(&mut self) -> bool {
        self.transport.direct().is_some()
    }

    /// The client's next request.
    pub(super) async fn receive(&mut self) -> Result<Request> {
        loop {
            let whole = self.whole()?;
            if let Some(request) = whole {
                return Ok(request);
            }
            self.make_room();
            let Wire { transport, inbox, start, end, .. } = self;
            let n = transport.read(inbox.get_mut(*end..).unwrap_or_default()).await.map_err(|e| cannot_receive(&e))?;
            if n == 0 {
                return Err(closed(*start < *end));
            }
            *end = end.saturating_add(n);
            self.note_ahead();
        }
    }

    /// Reads what the client sends apart from the runtime, waiting at most
    /// `within` for it, and says whether anything came. Nothing comes if
    /// the transport cannot be read so.
    pub(super) fn fill_within(&mut self, within: Duration) -> Result<bool> {
        self.make_room();
        let Wire { transport, inbox, start, end, .. } = self;
        let Some(direct) = transport.direct() else { return Ok(false) };
        direct.wait(within).map_err(|e| cannot_receive(&e))?;
        loop {
            let read = direct.read(inbox.get_mut(*end..).unwrap_or_default());
            match read {
                Ok(0) => return Err(closed(*start < *end)),
                Ok(n) => {
                    *end = end.saturating_add(n);
                    self.note_ahead();
                    return Ok(true);
                }
                Err(e) => {
                    if nothing_yet(&e) {
                        return Ok(false);
                    }
                    if e.kind() != ErrorKind::Interrupted {
                        return Err(cannot_receive(&e));
                    }
                }
            }
        }
    }

    /// The next request, if it has come whole and `take` gives something
    /// of it. A client's requests sent together are so read without
    /// waiting.
    pub(super) fn arrived<T>(&mut self, take: impl FnOnce(Request) -> Option<T>) -> Arrived<T> {
        let (kind, len) = match self.framed() {
            Ok(Some(framed)) => framed,
            Ok(None) => return Arrived::Awaited,
            Err(_) => return Arrived::Left,
        };
        let Ok(request) = self.decoded(kind, len) else { return Arrived::Left };
        match take(request) {
            Some(taken) => {
                self.consume(len);
                Arrived::Taken(taken)
            }
            None => Arrived::Left,
        }
    }

    /// The next request, taken, if it has come whole.
    fn whole(&mut self) -> Result<Option<Request>> {
        let Some((kind, len)) = self.framed()? else { return Ok(None) };
        let request = self.decoded(kind, len);
        self.consume(len);
        request.map(Some)
    }

    /// The next request, of `kind`, whose frame is `len` bytes. It is
    /// inflated first if it is compressed and compression was granted.
    fn decoded(&self, kind: u8, len: usize) -> Result<Request> {
        let body = self.body(len);
        if kind != COMPRESSED {
            return Request::decode_with(kind, body, &self.types);
        }
        if self.compress.is_none() {
            return Err(cannot_receive(&"a compressed frame, compression not granted"));
        }
        let (inner, inflated) = decompress(body, self.max_body)?;
        Request::decode_with(inner, &inflated, &self.types)
    }

    /// The kind and whole length of the next request, if it has come
    /// whole. It is refused by its header if that is malformed or declares
    /// more than `max_body`.
    fn framed(&self) -> Result<Option<(u8, usize)>> {
        let waiting = self.inbox.get(self.start..self.end).unwrap_or_default();
        let Some(head) = waiting.get(..HEADER) else { return Ok(None) };
        let head = <[u8; HEADER]>::try_from(head).map_err(|e| cannot_receive(&e))?;
        let (kind, length) = turborel_protocol::header(head, self.max_body)?;
        let len = HEADER.checked_add(length).ok_or_else(|| cannot_receive(&"a message too long"))?;
        Ok((waiting.len() >= len).then_some((kind, len)))
    }

    /// The body of the next request, whole at `len` bytes with its header.
    fn body(&self, len: usize) -> &[u8] {
        self.inbox.get(self.start.saturating_add(HEADER)..self.start.saturating_add(len)).unwrap_or_default()
    }

    /// Takes the next request's `len` bytes. The inbox, once emptied,
    /// shrinks back to `INBOX`.
    fn consume(&mut self, len: usize) {
        self.start = self.start.saturating_add(len);
        self.note_ahead();
        if self.start == self.end {
            (self.start, self.end) = (0, 0);
            if self.inbox.len() > INBOX {
                self.inbox.truncate(INBOX);
                self.inbox.shrink_to_fit();
            }
        }
    }

    /// Makes room past `end` for the next bytes. A full inbox is compacted,
    /// or grown by at most `RESERVED`.
    fn make_room(&mut self) {
        if self.start == self.end {
            (self.start, self.end) = (0, 0);
        }
        if self.end < self.inbox.len() {
            return;
        }
        if self.start > 0 {
            self.inbox.copy_within(self.start..self.end, 0);
            self.end = self.end.saturating_sub(self.start);
            self.start = 0;
        } else {
            let more = self.lacking().clamp(INBOX, RESERVED);
            self.inbox.resize(self.inbox.len().saturating_add(more), 0);
        }
    }

    /// The bytes the request begun in the inbox lacks, if its header has
    /// come, and otherwise `INBOX`.
    fn lacking(&self) -> usize {
        let head = self.inbox.get(self.start..self.start.saturating_add(HEADER)).and_then(|h| <[u8; HEADER]>::try_from(h).ok());
        let Some(Ok((_, length))) = head.map(|head| turborel_protocol::header(head, self.max_body)) else { return INBOX };
        HEADER.saturating_add(length).saturating_sub(self.end.saturating_sub(self.start))
    }

    /// Queues `replies` behind those not yet sent, for the next write, each
    /// frame compressed if compression was granted. The replies of requests
    /// a client pipelined so go out together.
    pub(super) fn queue(&mut self, replies: &[Reply]) {
        if self.sent == self.out.len() {
            self.out.clear();
            self.sent = 0;
        }
        let mut plain = Vec::new();
        let into = if self.compress.is_some() { &mut plain } else { &mut self.out };
        for reply in replies {
            told(reply, self.diagnostics).encode(into);
        }
        if let Some(threshold) = self.compress {
            compress_frames(&mut self.out, &plain, threshold);
        }
    }

    /// The bytes queued and not yet sent.
    pub(super) fn queued(&self) -> usize {
        self.out.len().saturating_sub(self.sent)
    }

    /// Whether the client's next request has come whole, so a client that
    /// pipelines its requests reads their replies together.
    pub(super) fn has_whole(&self) -> bool {
        matches!(self.framed(), Ok(Some(_)))
    }

    /// Writes the replies queued apart from the runtime, as much as the
    /// transport takes at once or within its wait, and says whether it
    /// wrote all of it. The rest is for `send_rest`. None of it is written
    /// if the transport cannot be written so.
    pub(super) fn sent_now(&mut self) -> Result<bool> {
        let Wire { transport, out, sent, .. } = self;
        let Some(direct) = transport.direct() else { return Ok(false) };
        while *sent < out.len() {
            let written = direct.write(out.get(*sent..).unwrap_or_default());
            match written {
                Ok(0) => return Err(cannot_send(&"the connection takes nothing")),
                Ok(n) => *sent = sent.saturating_add(n),
                Err(e) => {
                    if nothing_yet(&e) {
                        return Ok(false);
                    }
                    if e.kind() != ErrorKind::Interrupted {
                        return Err(cannot_send(&e));
                    }
                }
            }
        }
        // A stream TLS secures may hold the last records back, and a
        // write of them a signal interrupts is made again (RULES.md D1047).
        loop {
            match direct.flush() {
                Ok(()) => return Ok(true),
                Err(e) => {
                    if nothing_yet(&e) {
                        return Ok(false);
                    }
                    if e.kind() != ErrorKind::Interrupted {
                        return Err(cannot_send(&e));
                    }
                }
            }
        }
    }

    /// Writes the replies queued apart from the runtime, waiting at most
    /// `within` for the client to take each part, and says whether it wrote
    /// all of it.
    ///
    /// # Errors
    ///
    /// The write failed, so the connection is gone.
    pub(super) fn sent_within(&mut self, within: Duration) -> Result<bool> {
        let Some(direct) = self.transport.direct() else { return Ok(false) };
        direct.wait(within).map_err(|e| cannot_send(&e))?;
        self.sent_now()
    }

    /// Sends the rest of the replies queued, through the runtime.
    pub(super) async fn send_rest(&mut self) -> Result<()> {
        let rest = self.out.get(self.sent..).unwrap_or_default();
        self.transport.write_all(rest).await.map_err(|e| cannot_send(&e))?;
        self.sent = self.out.len();
        self.transport.flush().await.map_err(|e| cannot_send(&e))
    }

    /// Sends `replies` at once, behind any queued, in one write if they
    /// fit one.
    pub(super) async fn send_all(&mut self, replies: &[Reply]) -> Result<()> {
        self.queue(replies);
        self.send_rest().await
    }

    /// Sends `reply` now.
    pub(super) async fn send_now(&mut self, reply: &Reply) -> Result<()> {
        self.send_all(std::slice::from_ref(reply)).await
    }

    /// Closes the connection, its replies sent.
    pub(super) async fn close(&mut self) {
        // The connection ends whatever happens, and a client gone hears
        // nothing.
        let _ = self.transport.shutdown().await;
    }

    /// Tells the client of `why`, if it still listens, and closes.
    pub(super) async fn close_with(&mut self, why: &SqlError) {
        // Told only if it still listens, as a client gone hears nothing.
        let _ = self.send_now(&Reply::Error(Failure::from(why))).await;
        self.close().await;
    }

    /// Tells the client of `why`, closes its side, and takes what the
    /// client sends until it closes too or `within` runs out. A connection
    /// closed with a message unread is reset, and on Windows a reset loses
    /// what was sent before it, the refusal with it. With all taken, the
    /// close is clean and the client reads why. A client that has read its
    /// refusal closes at once, so this waits on none but one that neither
    /// sends nor closes.
    pub(super) async fn close_refusing(&mut self, why: &SqlError, within: Duration) {
        self.close_with(why).await;
        let mut sink = [0_u8; DRAINED];
        let drained = async {
            while let Ok(n) = self.transport.read(&mut sink).await {
                if n == 0 {
                    break;
                }
            }
        };
        // Waited for only this long, so a client that never closes is
        // dropped.
        let _ = tokio::time::timeout(within, drained).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wire of one end of a pipe of `capacity` bytes, taking bodies of
    /// at most `max_body`, and the other end.
    fn piped(capacity: usize, max_body: u32) -> (Wire, tokio::io::DuplexStream) {
        let (near, far) = tokio::io::duplex(capacity);
        (Wire::new(Box::new(near), max_body, TypeRegistry::default()), far)
    }

    /// `request`, encoded.
    fn encoded(request: &Request) -> Vec<u8> {
        let mut out = Vec::new();
        request.encode(&mut out);
        out
    }

    /// Verifies: [DESIGN] RULES.md D42. A request is read whole from the
    /// bytes it arrives in, however they are split. The next sent with it
    /// is found arrived, taken if asked for, and left if not or if it is not
    /// whole. A wire that no thread reads itself reads nothing apart from
    /// the runtime and sends nothing so, and the runtime sends it all.
    #[test]
    fn requests_are_framed_from_the_bytes_that_arrive() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let (mut wire, mut far) = piped(1024, 1024);
            let mut bytes = encoded(&Request::Query { sql: "SELECT 1".into(), ends: false, attributes: Vec::new(), multi: false });
            bytes.extend(encoded(&Request::Terminate));
            bytes.extend(encoded(&Request::Fetch { statement: 1, cursor: 0, rows: 2 }));
            let rest = bytes.split_off(3);
            far.write_all(&bytes).await.unwrap();
            let far = tokio::spawn(async move {
                far.write_all(&rest).await.unwrap();
                far
            });
            {
                let Request::Query { sql, .. } = wire.receive().await.unwrap() else { panic!("not the value expected") };
                assert_eq!(sql, "SELECT 1");
            }
            assert!(!wire.is_direct());
            assert!(!wire.fill_within(Duration::from_millis(1)).unwrap(), "not read apart from the runtime");
            assert!(matches!(wire.arrived(|_| None::<()>), Arrived::Left), "whole, not taken");
            let terminate = wire.arrived(|request| matches!(request, Request::Terminate).then_some(()));
            assert!(matches!(terminate, Arrived::Taken(())));
            assert!(matches!(wire.receive().await.unwrap(), Request::Fetch { statement: 1, cursor: 0, rows: 2 }));
            assert!(matches!(wire.arrived(|_| Some(())), Arrived::Awaited), "nothing there");
            wire.queue(&[Reply::Suspended]);
            assert!(!wire.sent_now().unwrap(), "not written apart from the runtime");
            wire.send_rest().await.unwrap();
            let mut far = far.await.unwrap();
            let mut expected = Vec::new();
            Reply::Suspended.encode(&mut expected);
            let mut got = vec![0; expected.len()];
            far.read_exact(&mut got).await.unwrap();
            assert_eq!(got, expected);
            wire.close().await;
            assert_eq!(far.read(&mut got).await.unwrap(), 0, "closed");
        });
    }

    /// Verifies: [DESIGN] RULES.md D231, D233. Replies queued wait behind
    /// those not yet sent and go in one write. Once all are sent, the next
    /// queued begins the buffer anew, so it holds one write's replies, not
    /// every reply sent. A request come whole is seen without taking it.
    /// Many come whole hold the inbox at `INBOX`, and the server reads no
    /// more until they are taken.
    #[test]
    fn replies_queue_into_one_write_and_requests_are_seen_whole() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let (mut wire, mut far) = piped(1 << 20, 1 << 20);
            let mut one = Vec::new();
            Reply::Suspended.encode(&mut one);
            wire.queue(&[Reply::Suspended]);
            wire.queue(&[Reply::Suspended]);
            assert_eq!(wire.queued(), 2 * one.len(), "behind the first");
            wire.send_rest().await.unwrap();
            assert_eq!(wire.queued(), 0);
            wire.queue(&[Reply::Suspended]);
            assert_eq!(wire.out.len(), one.len(), "begun anew");
            wire.send_rest().await.unwrap();
            let mut got = vec![0; 3 * one.len()];
            far.read_exact(&mut got).await.unwrap();
            assert_eq!(got, one.repeat(3));
            assert!(!wire.has_whole());
            let mut many = Vec::new();
            for _ in 0..2_000_u32 {
                many.extend(encoded(&Request::Fetch { statement: 1, cursor: 0, rows: 2 }));
            }
            far.write_all(&many).await.unwrap();
            assert!(matches!(wire.receive().await.unwrap(), Request::Fetch { .. }));
            assert!(wire.has_whole(), "the next come whole, not taken");
            assert_eq!(wire.inbox.len(), INBOX, "read no further than the inbox");
        });
    }

    /// Whether `receiving` is still waiting after a moment.
    async fn still_waiting(receiving: impl Future<Output = Result<Request>>) -> bool {
        tokio::time::timeout(Duration::from_millis(50), receiving).await.is_err()
    }

    /// Verifies: [DESIGN] RULES.md D42. A body longer than
    /// SERVER.MAX_MESSAGE_BYTES is refused by its header, before it is
    /// read. A long body allowed is taken as its bytes arrive. The inbox
    /// grows by at most `RESERVED` at a time, is never reserved whole, and
    /// shrinks back once the request is taken. A client closing within a
    /// message fails the connection.
    #[test]
    fn a_body_is_taken_as_it_arrives_never_reserved_whole() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let (mut short, mut client) = piped(1 << 20, 16);
            let long = Request::Query { sql: "x".repeat(200_000), ends: false, attributes: Vec::new(), multi: false };
            let bytes = encoded(&long);
            client.write_all(&bytes[..HEADER]).await.unwrap();
            let refused = short.receive().await.unwrap_err();
            assert!(refused.msg.contains("longer than"), "{}", refused.msg);
            let (mut wire, mut far) = piped(1 << 20, u32::MAX);
            far.write_all(&bytes[..RESERVED]).await.unwrap();
            assert!(still_waiting(wire.receive()).await);
            assert!(wire.inbox.len() <= bytes.len() && wire.inbox.len() < 2 * RESERVED, "grown by steps: {}", wire.inbox.len());
            far.write_all(&bytes[RESERVED..]).await.unwrap();
            {
                let Request::Query { sql, .. } = wire.receive().await.unwrap() else { panic!("not the value expected") };
                assert_eq!(sql.len(), 200_000);
            }
            assert_eq!(wire.inbox.len(), INBOX, "shrunk back");
            far.write_all(&bytes[..HEADER + 10]).await.unwrap();
            drop(far);
            assert!(wire.receive().await.unwrap_err().msg.contains("closed within a message"));
        });
    }
}

// A stream whose calls a signal interrupts, read and written apart from
// the runtime (RULES.md D1047).
#[cfg(test)]
mod interrupted;
