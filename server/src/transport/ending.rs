//! \[DESIGN\] How the server ends a connection while its client may still
//! be sending (RULES.md D3090). A socket closed with bytes unread resets
//! the connection, and a client on Windows then loses what it had received
//! and not yet read, the server's last reply with it. So every connection
//! the server closes, after a refusal, a failure, a Terminate or a TLS
//! handshake it refused, ends here. Its side is shut down first, so the
//! client reads an end after the last reply. What the client sends is then
//! read and thrown away until it closes, `DRAINED_BYTES` are taken or
//! `DRAINED_WITHIN` runs out, and only then is the socket closed, with
//! nothing unread for a client that keeps to the protocol.
//!
//! The drain is a wait of the connection's task on the runtime, never of a
//! thread. The connection's places were given back as it shut down
//! (`holding.rs`), so a client slow to close holds a socket for the bound
//! and nothing the server counts.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::Transport;

/// \[DESIGN\] The most bytes read from a client after the server has shut
/// down its side. They are what it sent before it could read the end. Not
/// yet authenticated, that is one message, of at most
/// `native::LOGIN_MESSAGE_BYTES` and its header. Pipelining, it is what
/// TCP let it send ahead of the replies. The bound is 64 KiB, the largest
/// window a TCP header offers unscaled, its window field being 16 bits
/// [RFC 9293 §3.1]. It holds a login message four times over. A client
/// sending past it is not waiting on a reply, and is cut off.
pub(crate) const DRAINED_BYTES: usize = 64 * 1024;

/// \[DESIGN\] The longest the server waits, once it has shut down its
/// side, for the client's bytes in flight and then its close. Both take a
/// round trip and the client's turn to run. One second is the least
/// retransmission timeout RFC 6298 §2.4 lets a TCP sender keep, the time
/// TCP itself takes as longer than a round trip it has not measured. A
/// client not done by then is slow or hostile, and is closed.
pub(crate) const DRAINED_WITHIN: Duration = Duration::from_secs(1);

/// \[DESIGN\] The bytes read at a time. They are thrown away, so a page of
/// 4 KiB on the task's stack is enough, and `DRAINED_BYTES` take sixteen
/// reads.
const SINK: usize = 4 * 1024;

/// Ends `transport`'s connection, its last reply written. It shuts down
/// the server's side and, if that ends the client's reads
/// (`Transport::half_closes`), reads what the client sends until it
/// closes, `DRAINED_BYTES` are taken or `DRAINED_WITHIN` runs out, the
/// shutdown within that time too. The caller then drops the transport,
/// which closes it.
pub(crate) async fn end(transport: &mut dyn Transport) {
    let ending = async {
        // The connection ends whatever the shutdown gives, and a client
        // gone hears nothing.
        let _ = transport.shutdown().await;
        if transport.half_closes() {
            drained(transport, DRAINED_BYTES).await;
        }
    };
    // Waited for only this long, so a client that neither closes nor sends
    // past the bound is let go. The socket closes as it is dropped either
    // way.
    let _ = tokio::time::timeout(DRAINED_WITHIN, ending).await;
}

/// Reads and throws away what `transport`'s client sends until it closes,
/// a read fails or `most` bytes are taken, and gives the bytes taken.
async fn drained(transport: &mut dyn Transport, most: usize) -> usize {
    let mut sink = [0_u8; SINK];
    let mut taken = 0_usize;
    while taken < most {
        match transport.read(&mut sink).await {
            Ok(0) | Err(_) => break,
            Ok(n) => taken = taken.saturating_add(n),
        }
    }
    taken
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf};

    use super::*;

    /// A stream whose shutdown does not end its peer's reads, as a named
    /// pipe's does not.
    struct Unended(DuplexStream);

    impl Transport for Unended {}

    impl AsyncRead for Unended {
        fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.0).poll_read(cx, buf)
        }
    }

    impl AsyncWrite for Unended {
        fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
            Pin::new(&mut self.0).poll_write(cx, buf)
        }

        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.0).poll_flush(cx)
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap()
    }

    /// Verifies: [DESIGN] RULES.md D3090. The bound in bytes holds a whole
    /// login message and its header, so a refused client's Hello is always
    /// read in full.
    #[test]
    fn the_drain_holds_a_login_message() {
        let login = usize::try_from(crate::native::LOGIN_MESSAGE_BYTES).unwrap().saturating_add(turborel_protocol::HEADER);
        assert!(DRAINED_BYTES > login, "{DRAINED_BYTES} past {login}");
    }

    /// Verifies: [DESIGN] RULES.md D3090. The client reads the server's
    /// last bytes and then the end, and the server reads what the client
    /// sent until the client closes. A client that sends without end is
    /// read no further than `DRAINED_BYTES`, and less than a read past
    /// them.
    #[test]
    fn the_drain_takes_what_the_client_sends_until_it_closes_or_the_bound() {
        runtime().block_on(async {
            let (mut near, mut far) = tokio::io::duplex(SINK);
            near.write_all(b"last").await.unwrap();
            far.write_all(b"hello").await.unwrap();
            let client = tokio::spawn(async move {
                let mut heard = Vec::new();
                far.read_to_end(&mut heard).await.unwrap();
                heard
            });
            end(&mut near).await;
            assert_eq!(client.await.unwrap(), b"last", "the last reply, then the end");
            let (mut closing, mut closed) = tokio::io::duplex(SINK);
            closed.write_all(b"hello").await.unwrap();
            drop(closed);
            assert_eq!(drained(&mut closing, DRAINED_BYTES).await, 5, "until the client closes");
            let (mut flooded, mut flooding) = tokio::io::duplex(SINK);
            let flood = tokio::spawn(async move { while flooding.write_all(&[0_u8; SINK]).await.is_ok() {} });
            let taken = drained(&mut flooded, DRAINED_BYTES).await;
            assert!((DRAINED_BYTES..DRAINED_BYTES.saturating_add(SINK)).contains(&taken), "{taken}");
            drop(flooded);
            flood.await.unwrap();
        });
    }

    /// Verifies: [DESIGN] RULES.md D3090. A stream whose shutdown does not
    /// end its peer's reads is closed at once, nothing read from it, as a
    /// drain would wait out its time on a client that sees no end.
    #[test]
    fn a_stream_that_does_not_half_close_is_not_drained() {
        runtime().block_on(async {
            let (near, mut far) = tokio::io::duplex(SINK);
            far.write_all(b"hello").await.unwrap();
            let mut unended = Unended(near);
            end(&mut unended).await;
            let mut left = [0_u8; 5];
            unended.0.read_exact(&mut left).await.unwrap();
            assert_eq!(&left, b"hello", "left unread");
        });
    }
}
