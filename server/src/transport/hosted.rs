//! \[EXTENSION\] A host plug-in's listener (RULES.md D254). It serves
//! connections a program takes however it takes them. Their bytes are
//! relayed in protocol frames, and no socket is passed between processes.
//!
//! Each connection keeps a process of the program for as long as it is
//! open, so PLUGINS.PROCESSES bounds how many are open at once. ACCEPT
//! waits in the program `WAIT_MS` for a client, and is asked again until
//! one comes. So a call never outlasts PLUGINS.CALL_TIMEOUT_MS while no
//! client comes. The bytes then pass in RELAY calls. Each carries what the
//! server wrote, and is answered by what the client sent, or by nothing
//! once the program waited `WAIT_MS` for it. So there is one call an
//! exchange while the client talks, and one each `WAIT_MS` while it is
//! quiet.

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};
use turborel::bytes::{Put, Reader};
use turborel::error::Result;
use turborel::plugin::hosted::{HostLease, HostLink};
use turborel::plugin::payload::hosted::{LISTENER_ACCEPT, LISTENER_RELAY};

use super::{Accepting, Listener, Transport};
use crate::auth::Peer;

/// \[DESIGN\] How long, in milliseconds, a relay waits in the program for
/// the client when the server has nothing to send. It is short, so a reply
/// is not held behind a wait, and far within PLUGINS.CALL_TIMEOUT_MS.
pub const WAIT_MS: u32 = 50;
/// \[DESIGN\] How long the server is given to answer what the client sent,
/// before the relay waits on the client again. It is `WAIT_MS`, so a reply
/// ready soon goes in the same call.
const ANSWER_WAIT: Duration = Duration::from_millis(50);
/// The bytes a relayed connection buffers each way.
const BUFFER: usize = 1 << 16;

/// A host plug-in's listener.
pub struct HostListener {
    link: HostLink,
}

impl HostListener {
    /// The listener `link` reaches.
    pub fn new(link: HostLink) -> HostListener {
        HostListener { link }
    }
}

impl Listener for HostListener {
    fn accept(&self) -> Accepting<'_> {
        let link = self.link.clone();
        Box::pin(async move {
            let running = link.clone();
            let quit = Quit(Arc::new(AtomicBool::new(false)));
            let quitting = Arc::clone(&quit.0);
            let taken = tokio::task::spawn_blocking(move || accepted(&link, &quitting)).await.map_err(io::Error::other)?;
            drop(quit);
            if running.running().is_err() {
                // The node stopped. No connection comes again, and the
                // server is stopped as its operator hears (RULES.md D229).
                std::future::pending::<()>().await;
            }
            let (lease, peer) = taken.map_err(|e| io::Error::other(e.to_string()))?;
            let (ours, theirs) = tokio::io::duplex(BUFFER);
            tokio::spawn(pump(Arc::new(lease), ours));
            let stream: Box<dyn Transport> = Box::new(Relayed(theirs));
            Ok((stream, peer))
        })
    }

    fn address(&self) -> String {
        format!("host plug-in {}.{}", self.link.plugin().manifest.name, self.link.object())
    }
}

/// Set as the server stops waiting for a connection, so the wait ends.
struct Quit(Arc<AtomicBool>);

impl Drop for Quit {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// A connection the program took, on the process kept for it, and who it
/// is from. That is a TCP address if the program names one, else this
/// machine. It is asked again each `WAIT_MS` until one comes, or `quit` is
/// set.
fn accepted(link: &HostLink, quit: &AtomicBool) -> Result<(HostLease, Peer)> {
    let lease = link.lease()?;
    let from = loop {
        if quit.load(Ordering::Acquire) {
            return Err(turborel::error::SqlError::new(turborel::error::Code::Api, "[DESIGN] the server stopped waiting for a connection"));
        }
        let mut payload = Vec::new();
        payload.put_u32(WAIT_MS);
        let got = lease.call(LISTENER_ACCEPT, payload)?;
        let mut r = Reader::received(&got, "plug-in result");
        if r.u8()? == 1 {
            break r.str()?;
        }
    };
    Ok((lease, peer_of(&from)))
}

/// \[DESIGN\] The client the program names by `from`, a TCP address or
/// nothing. A client it names no address of is from nowhere known, so it
/// is not taken as one of this machine, and SERVER.TRUST_LOCAL never
/// admits it (RULES.md D254). Neither is secure, as nothing says how its
/// bytes came.
fn peer_of(from: &str) -> Peer {
    from.parse::<SocketAddr>().map_or_else(|_| Peer::relayed(), Peer::tcp)
}

/// Relays a connection's bytes until either side closes.
async fn pump(lease: Arc<HostLease>, mut ours: DuplexStream) {
    let mut out = vec![0_u8; BUFFER];
    let mut answering = false;
    loop {
        let wait = if answering { ANSWER_WAIT } else { Duration::ZERO };
        let n = match tokio::time::timeout(wait, ours.read(&mut out)).await {
            Ok(Ok(0) | Err(_)) => return,
            Ok(Ok(n)) => n,
            Err(_) => 0,
        };
        let sent = out.get(..n).unwrap_or_default().to_vec();
        let waits = if n == 0 { WAIT_MS } else { 0 };
        let relayed = Arc::clone(&lease);
        let Ok(Ok((closed, back))) = tokio::task::spawn_blocking(move || relay(&relayed, waits, &sent)).await else {
            return;
        };
        answering = !back.is_empty();
        if ours.write_all(&back).await.is_err() || closed {
            return;
        }
    }
}

/// One RELAY of `sent` to the client, with a wait of `waits` milliseconds
/// at most for it. It returns whether the client closed, and what it sent.
fn relay(lease: &HostLease, waits: u32, sent: &[u8]) -> Result<(bool, Vec<u8>)> {
    let mut payload = Vec::with_capacity(sent.len().saturating_add(8));
    payload.put_u32(waits);
    payload.put_bytes(sent);
    let got = lease.call(LISTENER_RELAY, payload)?;
    let mut r = Reader::received(&got, "plug-in result");
    Ok((r.u8()? == 1, r.bytes()?.to_vec()))
}

/// The server's end of a relayed connection.
struct Relayed(DuplexStream);

impl AsyncRead for Relayed {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl AsyncWrite for Relayed {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

impl Transport for Relayed {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{Authenticator, Step, Trust};

    /// Verifies: [DESIGN] RULES.md D254, D42. A client a host plug-in
    /// relays is from the TCP address the program names, and is not
    /// secure. One the program names no address of is not taken as of
    /// this machine, so trust refuses it. Regression test (R-TEST-7). It
    /// was taken as a local socket's client, so trust admitted any user
    /// it named.
    #[test]
    fn a_relayed_client_of_no_address_is_not_of_this_machine() {
        let named = peer_of("192.0.2.7:5000");
        assert_eq!((named.name(), named.is_local(), named.secure), ("192.0.2.7:5000".to_owned(), false, false));
        assert!(peer_of("127.0.0.1:9").is_local(), "a loopback address the program names is this machine's");
        let unnamed = peer_of("");
        assert!(!unnamed.is_local() && !unnamed.secure, "{}", unnamed.name());
        assert!(matches!(Trust.begin("X", &unnamed).step(b""), Step::Refuse(_)), "trust admits no one from nowhere known");
    }
}
