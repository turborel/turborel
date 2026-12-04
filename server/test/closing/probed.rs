//! A server whose TCP streams tell, as each is closed, whether the client
//! had sent bytes the server left unread. A socket so closed resets its
//! connection, which on Windows loses the server's last reply, and which
//! Linux shows a client only after the end it reads. So the server's own
//! side is looked at, the same on every platform (RULES.md D3090).

use std::io;
use std::mem::MaybeUninit;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use turborel::db::Database;
use turborel_server::auth::{Peer, Trust};
use turborel_server::native::Native;
use turborel_server::server::{Endpoint, Server};
use turborel_server::transport::{Accepting, Listener, Transport};

/// A TCP listener whose streams tell on `told` whether bytes were left
/// unread as each closes.
struct Probing {
    listener: TcpListener,
    told: Sender<bool>,
}

impl Listener for Probing {
    fn accept(&self) -> Accepting<'_> {
        Box::pin(async {
            let (stream, address) = self.listener.accept().await?;
            stream.set_nodelay(true)?;
            let probed: Box<dyn Transport> = Box::new(Probed { stream, told: self.told.clone() });
            Ok((probed, Peer::tcp(address)))
        })
    }

    fn address(&self) -> String {
        self.listener.local_addr().map_or_else(|e| e.to_string(), |a| a.to_string())
    }
}

/// A TCP stream that tells, as it is dropped and before its socket
/// closes, whether the client's bytes are left in it.
struct Probed {
    stream: TcpStream,
    told: Sender<bool>,
}

impl Drop for Probed {
    fn drop(&mut self) {
        // The socket does not block, so a peek finds bytes there, the
        // client's end (0), or nothing yet.
        let mut byte = [MaybeUninit::<u8>::uninit()];
        let unread = socket2::SockRef::from(&self.stream).peek(&mut byte).is_ok_and(|n| n > 0);
        // The test may be done with the reports.
        let _ = self.told.send(unread);
    }
}

impl Transport for Probed {
    fn half_closes(&self) -> bool {
        true
    }
}

impl AsyncRead for Probed {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for Probed {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

/// A server of `db`, trusting every client, on a probing listener at
/// 127.0.0.1. It stops when dropped.
pub struct Probe {
    /// Where it listens.
    pub address: SocketAddr,
    /// For each connection closed, in turn, whether bytes were left unread.
    pub closed: Receiver<bool>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Probe {
    /// A server of `db` as `Probe` says.
    pub fn start(db: &Database) -> Probe {
        let (told, closed) = channel();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let (bound, address) = std::sync::mpsc::channel();
        let mut server = Server::new(db.clone()).unwrap();
        server.add_authenticator(Arc::new(Trust)).unwrap();
        let thread = std::thread::spawn(move || {
            let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
            runtime.block_on(async move {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                bound.send(listener.local_addr().unwrap()).unwrap();
                let listener: Box<dyn Listener> = Box::new(Probing { listener, told });
                let endpoint = Endpoint { listener, protocol: Arc::new(Native), tls: None };
                server.serve(vec![endpoint], async { drop(stopped.await) }).await;
            });
        });
        Probe { address: address.recv().unwrap(), closed, stop: Some(stop), thread: Some(thread) }
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            // The server may have stopped already.
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}
