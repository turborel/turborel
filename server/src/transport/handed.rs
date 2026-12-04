//! \[DESIGN\] A stream handed between the runtime and a thread (RULES.md
//! D42). The runtime has it, registered with it, until a worker waits on
//! it for a fast client's next request (`Direct::wait`). Then the thread
//! has it alone, the runtime's interest in it given up, so a request that
//! comes wakes no thread but the one waiting for it. The runtime has it
//! again as it next reads or writes it (`native/wire.rs`). TCP and Unix
//! sockets are handed so (`Socket`). Each is a socket of the standard
//! library's, registered with the runtime and taken back from it whole, in
//! the mode of whoever has it.

use std::io::{self, Read, Write};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::runtime::Handle;

use super::{Direct, Transport, Watch};

/// A socket of the standard library's, as a thread reads and writes it,
/// and as the runtime does once it is registered.
pub trait Socket: Read + Write + Send + Unpin + Sized + 'static {
    /// It, registered with the runtime, as the runtime reads and writes it.
    type Registered: AsyncRead + AsyncWrite + Unpin + Send + 'static;
    /// Whether its reads and writes return at once with what there is, or
    /// wait for it.
    ///
    /// # Errors
    ///
    /// The system's error if the socket cannot be told.
    fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()>;
    /// How long a read or a write waits, when they do.
    ///
    /// # Errors
    ///
    /// The system's error if the socket cannot be told.
    fn set_timeouts(&self, within: Option<Duration>) -> io::Result<()>;
    /// It, registered with the runtime of the task calling this. Its reads
    /// and writes must return at once first.
    ///
    /// # Errors
    ///
    /// The system's error if it cannot be registered.
    fn register(self) -> io::Result<Self::Registered>;
    /// `registered`, taken back from the runtime.
    ///
    /// # Errors
    ///
    /// The system's error if it cannot be taken back.
    fn deregister(registered: Self::Registered) -> io::Result<Self>;
    /// What `registered` has to read now, into `buf`, or `WouldBlock` for
    /// nothing.
    ///
    /// # Errors
    ///
    /// The read's.
    fn read_now(registered: &Self::Registered, buf: &mut [u8]) -> io::Result<usize>;
    /// How much of `buf` `registered` takes now, or `WouldBlock` for nothing.
    ///
    /// # Errors
    ///
    /// The write's.
    fn write_now(registered: &Self::Registered, buf: &[u8]) -> io::Result<usize>;
    /// How much of `bufs`, in order, `registered` takes now in one write, or
    /// `WouldBlock` for nothing.
    ///
    /// # Errors
    ///
    /// The write's.
    fn write_vectored_now(registered: &Self::Registered, bufs: &[io::IoSlice<'_>]) -> io::Result<usize>;
    /// A copy of `registered`'s socket, to watch its peer (`Watch`).
    ///
    /// # Errors
    ///
    /// The system's error if it cannot be copied.
    fn copied(registered: &Self::Registered) -> io::Result<socket2::Socket>;
}

impl Socket for std::net::TcpStream {
    type Registered = tokio::net::TcpStream;

    fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        std::net::TcpStream::set_nonblocking(self, nonblocking)
    }

    fn set_timeouts(&self, within: Option<Duration>) -> io::Result<()> {
        self.set_read_timeout(within)?;
        self.set_write_timeout(within)
    }

    fn register(self) -> io::Result<tokio::net::TcpStream> {
        tokio::net::TcpStream::from_std(self)
    }

    fn deregister(registered: tokio::net::TcpStream) -> io::Result<Self> {
        registered.into_std()
    }

    fn read_now(registered: &tokio::net::TcpStream, buf: &mut [u8]) -> io::Result<usize> {
        registered.try_read(buf)
    }

    fn write_now(registered: &tokio::net::TcpStream, buf: &[u8]) -> io::Result<usize> {
        registered.try_write(buf)
    }

    fn write_vectored_now(registered: &tokio::net::TcpStream, bufs: &[io::IoSlice<'_>]) -> io::Result<usize> {
        registered.try_write_vectored(bufs)
    }

    fn copied(registered: &tokio::net::TcpStream) -> io::Result<socket2::Socket> {
        socket2::SockRef::from(registered).try_clone()
    }
}

#[cfg(unix)]
impl Socket for std::os::unix::net::UnixStream {
    type Registered = tokio::net::UnixStream;

    fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        std::os::unix::net::UnixStream::set_nonblocking(self, nonblocking)
    }

    fn set_timeouts(&self, within: Option<Duration>) -> io::Result<()> {
        self.set_read_timeout(within)?;
        self.set_write_timeout(within)
    }

    fn register(self) -> io::Result<tokio::net::UnixStream> {
        tokio::net::UnixStream::from_std(self)
    }

    fn deregister(registered: tokio::net::UnixStream) -> io::Result<Self> {
        registered.into_std()
    }

    fn read_now(registered: &tokio::net::UnixStream, buf: &mut [u8]) -> io::Result<usize> {
        registered.try_read(buf)
    }

    fn write_now(registered: &tokio::net::UnixStream, buf: &[u8]) -> io::Result<usize> {
        registered.try_write(buf)
    }

    fn write_vectored_now(registered: &tokio::net::UnixStream, bufs: &[io::IoSlice<'_>]) -> io::Result<usize> {
        registered.try_write_vectored(bufs)
    }

    fn copied(registered: &tokio::net::UnixStream) -> io::Result<socket2::Socket> {
        socket2::SockRef::from(registered).try_clone()
    }
}

/// Who has the stream.
enum Held<S: Socket> {
    /// The runtime, with the stream registered.
    Runtime(S::Registered),
    /// A thread, which waits as long as `Handed::timeout` for what it lacks.
    Thread(S),
    /// No one, because it was lost as it was handed over. So it is read and
    /// written no more.
    Lost,
}

/// \[DESIGN\] A stream handed between the runtime and a thread. A wait is
/// set in whole milliseconds, the finest a socket's is, and only as it
/// changes. A worker asking for a fast client's next request asks for the
/// same wait, less the microseconds gone, so it sets nothing
/// (`native/lent.rs`).
pub struct Handed<S: Socket> {
    held: Held<S>,
    /// How long the thread's reads and writes wait, if it was ever set.
    timeout: Option<Duration>,
    /// The runtime the stream is registered with, as it is handed back.
    runtime: Handle,
    /// A watch on its peer, made as it is taken, unless its socket could
    /// not be copied (RULES.md D335).
    watch: Option<Watch>,
}

/// One millisecond, the finest a socket's wait is set in.
const MILLI: Duration = Duration::from_millis(1);

/// `within` rounded up to whole milliseconds, one at least, as the system refuses a socket's wait of none.
fn whole_millis(within: Duration) -> Duration {
    let truncated = Duration::from_millis(u64::try_from(within.as_millis()).unwrap_or(u64::MAX));
    if truncated < within || truncated.is_zero() { truncated.saturating_add(MILLI) } else { truncated }
}

/// The stream was lost as it was handed over.
fn lost() -> io::Error {
    io::Error::new(io::ErrorKind::NotConnected, "[DESIGN] the stream was lost as it was handed between the runtime and a thread")
}

impl<S: Socket> Handed<S> {
    /// `registered`, of the runtime of the task calling this.
    ///
    /// # Errors
    ///
    /// `Other` if it is called outside a runtime.
    pub fn new(registered: S::Registered) -> io::Result<Handed<S>> {
        let runtime = Handle::try_current().map_err(io::Error::other)?;
        let watch = S::copied(&registered).ok().map(Watch::of);
        Ok(Handed { held: Held::Runtime(registered), timeout: None, runtime, watch })
    }

    /// Hands the stream to a thread, if the runtime has it. It waits from
    /// now, as long as `timeout` says.
    ///
    /// # Errors
    ///
    /// The system's error, and then the stream is lost.
    fn hand_to_thread(&mut self) -> io::Result<()> {
        self.held = match std::mem::replace(&mut self.held, Held::Lost) {
            Held::Runtime(registered) => {
                let socket = S::deregister(registered)?;
                socket.set_nonblocking(false)?;
                Held::Thread(socket)
            }
            held @ (Held::Thread(_) | Held::Lost) => held,
        };
        Ok(())
    }

    /// Hands the stream to the runtime, if a thread has it.
    ///
    /// # Errors
    ///
    /// The system's error, and then the stream is lost.
    fn hand_to_runtime(&mut self) -> io::Result<()> {
        self.held = match std::mem::replace(&mut self.held, Held::Lost) {
            Held::Thread(socket) => {
                socket.set_nonblocking(true)?;
                let _entered = self.runtime.enter();
                Held::Runtime(socket.register()?)
            }
            held @ (Held::Runtime(_) | Held::Lost) => held,
        };
        Ok(())
    }

    /// The stream as the runtime's, handed to it if a thread had it.
    ///
    /// # Errors
    ///
    /// `NotConnected` if the stream is lost.
    fn registered(&mut self) -> io::Result<&mut S::Registered> {
        self.hand_to_runtime()?;
        match &mut self.held {
            Held::Runtime(registered) => Ok(registered),
            Held::Thread(_) | Held::Lost => Err(lost()),
        }
    }
}

impl<S: Socket> AsyncRead for Handed<S> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(self.get_mut().registered()?).poll_read(cx, buf)
    }
}

impl<S: Socket> AsyncWrite for Handed<S> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(self.get_mut().registered()?).poll_write(cx, buf)
    }

    fn poll_write_vectored(self: Pin<&mut Self>, cx: &mut Context<'_>, bufs: &[io::IoSlice<'_>]) -> Poll<io::Result<usize>> {
        Pin::new(self.get_mut().registered()?).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        match &self.held {
            Held::Runtime(registered) => registered.is_write_vectored(),
            Held::Thread(_) | Held::Lost => false,
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(self.get_mut().registered()?).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(self.get_mut().registered()?).poll_shutdown(cx)
    }
}

impl<S: Socket> Read for Handed<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match &mut self.held {
            Held::Runtime(registered) => S::read_now(registered, buf),
            Held::Thread(socket) => socket.read(buf),
            Held::Lost => Err(lost()),
        }
    }
}

impl<S: Socket> Write for Handed<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match &mut self.held {
            Held::Runtime(registered) => S::write_now(registered, buf),
            Held::Thread(socket) => socket.write(buf),
            Held::Lost => Err(lost()),
        }
    }

    // A TLS session's records go in one write, not one each.
    fn write_vectored(&mut self, bufs: &[io::IoSlice<'_>]) -> io::Result<usize> {
        match &mut self.held {
            Held::Runtime(registered) => S::write_vectored_now(registered, bufs),
            Held::Thread(socket) => socket.write_vectored(bufs),
            Held::Lost => Err(lost()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match &mut self.held {
            // A socket the runtime has holds nothing back from a write.
            Held::Runtime(_) => Ok(()),
            Held::Thread(socket) => socket.flush(),
            Held::Lost => Err(lost()),
        }
    }
}

impl<S: Socket> Direct for Handed<S> {
    fn wait(&mut self, within: Duration) -> io::Result<()> {
        self.hand_to_thread()?;
        let Held::Thread(socket) = &self.held else { return Err(lost()) };
        let wait = whole_millis(within);
        if self.timeout != Some(wait) {
            socket.set_timeouts(Some(wait))?;
            self.timeout = Some(wait);
        }
        Ok(())
    }
}

impl<S: Socket> Transport for Handed<S> {
    fn direct(&mut self) -> Option<&mut dyn Direct> {
        Some(self)
    }

    fn watch(&self) -> Option<Watch> {
        self.watch.clone()
    }

    // A TCP or Unix stream's shutdown sends its end, and the peer may
    // still send.
    fn half_closes(&self) -> bool {
        true
    }
}

// Unit tests of a stream handed between the runtime and a thread.
#[cfg(test)]
mod tests;
