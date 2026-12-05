//! \[DESIGN\] A watch on a connection's peer (RULES.md D335). It is a copy
//! of its socket, never read, only looked at. So the connection's task
//! finds a client gone while a worker runs its statement, with the stream
//! lent to the worker (`native.rs`), and has it canceled (RULES.md D44).
//!
//! A look peeks at the socket's next byte, taking nothing. No byte, as when
//! the client closed its end, or an error, as when the connection was
//! reset, is the client gone. A byte is a request sent ahead, which tells
//! nothing, so it is looked at again. So is the end of the stream while the
//! connection's inbox holds what the client sent ahead, already read from
//! the socket. So a client that shut its side after its requests hears each
//! reply (RULES.md D234).
//!
//! The copy shares the socket's mode, so a plain peek would wait as long as
//! a read of the worker's would. Where the system lets one call return at
//! once whatever the mode (`MSG_DONTWAIT`), a look is made so, on the
//! connection's task (RULES.md D3704). Elsewhere it is made on a thread of
//! the blocking pool. A look there every `LOOK_AGAIN` of every connection
//! whose request runs woke an idle thread of the pool each time, and the
//! pool wakes the one idle longest, so no idle thread ever reached the
//! pool's keep-alive and retired. A server kept every thread its busiest
//! moment made, each with the copies of pages its statements left in it.
//!
//! A client that sent a request ahead and then closed is found only as the
//! worker reads that request. One behind TLS that closed with its closing
//! alert is found so too, because the alert is a byte to read.

use std::io::ErrorKind;
use std::mem::MaybeUninit;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// \[DESIGN\] `MSG_PEEK`, a read that takes nothing, of the same value on
/// every system the server is built for.
const MSG_PEEK: i32 = 0x2;
/// \[DESIGN\] `MSG_DONTWAIT`, a read that returns at once whatever the
/// socket's mode, as Linux's `<bits/socket.h>` defines it (RULES.md
/// D3704).
#[cfg(any(target_os = "linux", target_os = "android"))]
const MSG_DONTWAIT: Option<i32> = Some(0x40_i32);
/// See the definition for Linux. As the BSDs' and macOS's `<sys/socket.h>`
/// define it.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
const MSG_DONTWAIT: Option<i32> = Some(0x80_i32);
/// See the definition for Linux. None elsewhere, as on Windows.
#[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos", target_os = "ios", target_os = "freebsd")))]
const MSG_DONTWAIT: Option<i32> = None;

/// A watch on a connection's peer.
#[derive(Clone)]
pub struct Watch {
    socket: Arc<socket2::Socket>,
    /// Whether the connection's inbox holds what its client sent ahead,
    /// if the connection tells.
    ahead: Option<Arc<AtomicBool>>,
}

impl Watch {
    /// A watch through `copy`, a copy of the connection's socket.
    pub(crate) fn of(copy: socket2::Socket) -> Watch {
        Watch { socket: Arc::new(copy), ahead: None }
    }

    /// It, told by `ahead` whether the connection's inbox holds what its
    /// client sent ahead.
    pub(crate) fn told(self, ahead: Arc<AtomicBool>) -> Watch {
        Watch { ahead: Some(ahead), ..self }
    }

    /// Whether the peer is gone, as a look at the socket with the read's
    /// `flags` tells. It is gone at the end of its stream with nothing sent
    /// ahead held, or on an error.
    fn gone(&self, flags: i32) -> bool {
        let mut next = [MaybeUninit::uninit()];
        match self.socket.recv_with_flags(&mut next, flags) {
            Ok(read) => read == 0 && !self.ahead.as_ref().is_some_and(|a| a.load(Ordering::Acquire)),
            Err(e) => !matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted),
        }
    }

    /// Done once the peer is gone. It is looked at every `every`, the first
    /// look after the first `every`, at once where the system lets a look
    /// not wait, else on the blocking pool, as the module says.
    pub(crate) async fn gone_within(self, every: Duration) {
        loop {
            tokio::time::sleep(every).await;
            if self.looked().await {
                return;
            }
        }
    }

    /// One look, whether the peer is gone.
    async fn looked(&self) -> bool {
        if let Some(at_once) = MSG_DONTWAIT {
            return self.gone(MSG_PEEK | at_once);
        }
        let watch = self.clone();
        // A look whose thread was lost tells the peer is gone no more than
        // it tells it is not, so it is looked at again.
        tokio::task::spawn_blocking(move || watch.gone(MSG_PEEK)).await.unwrap_or(false)
    }
}

// Unit tests of a look at a peer (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc;

    use super::*;

    /// The longest the test waits for a look said to return at once. The
    /// bound only turns a wait into a failure (R-TEST-5).
    const PATIENCE: Duration = Duration::from_secs(10);

    /// Verifies: [DESIGN] RULES.md D335, D3704. Where the system lets a
    /// read return at once, a look at a client that sent nothing tells it
    /// is there at once, though its socket waits a minute on a read, so the
    /// connection's task looks itself and wakes no thread of the blocking
    /// pool. Once the client has gone the look tells so. Regression test
    /// (R-TEST-7). A look peeked in the socket's own mode, so it was made on
    /// the blocking pool, and every look of every connection whose request
    /// ran woke an idle thread there, which so never retired.
    #[test]
    fn a_look_returns_at_once_whatever_the_socket_waits() {
        let Some(at_once) = MSG_DONTWAIT else { return };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (served, _) = listener.accept().unwrap();
        served.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        let watch = Watch::of(socket2::Socket::from(served.try_clone().unwrap()));
        let (told, heard) = mpsc::channel();
        let looking = watch.clone();
        let thread = std::thread::spawn(move || told.send(looking.gone(MSG_PEEK | at_once)).unwrap());
        assert_eq!(heard.recv_timeout(PATIENCE), Ok(false), "there, and told at once");
        thread.join().unwrap();
        drop(client);
        assert!(watch.gone(MSG_PEEK), "a look that waits sees the client's end");
        assert!(watch.gone(MSG_PEEK | at_once), "and one at once sees it after");
    }
}
