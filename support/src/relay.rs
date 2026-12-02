//! A relay of TCP connections, the stable address of a replica group's
//! member in tests of its links (RULES.md D1621). It forwards each
//! connection it takes to the address it is pointed at as it takes it. It
//! never carries a connection's end. A connection closed or reset at one
//! end goes silent at the other, never closed, and frames sent into it are
//! lost, as when a member's old address drops every packet. A member made
//! again at a new address is pointed at (`point`), and the connections
//! to its old one stay silent. `silence` makes every connection through it
//! silent at once, both ways.

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// A relay listening at a port of the loopback address.
pub struct Relay {
    port: u16,
    shared: Arc<Shared>,
    accepting: Option<JoinHandle<()>>,
}

/// What a relay's threads share.
struct Shared {
    /// Where a connection taken now is forwarded.
    to: Mutex<SocketAddr>,
    /// Every socket of the relay's, held open until it is dropped.
    held: Mutex<Vec<TcpStream>>,
    /// The connections made before this count of `silence` calls are silent.
    silenced: AtomicU64,
    /// Whether the relay is dropped.
    stopped: AtomicBool,
}

impl Relay {
    /// A relay forwarding to `to`.
    pub fn new(to: SocketAddr) -> Relay {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let shared =
            Arc::new(Shared { to: Mutex::new(to), held: Mutex::default(), silenced: AtomicU64::new(0), stopped: AtomicBool::new(false) });
        let taking = Arc::clone(&shared);
        let accepting = std::thread::spawn(move || take_all(&listener, &taking));
        Relay { port, shared, accepting: Some(accepting) }
    }

    /// The port it listens at.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Forwards the connections taken from now on to `to`.
    pub fn point(&self, to: SocketAddr) {
        *self.shared.to.lock().unwrap() = to;
    }

    /// Makes every connection through it now silent both ways, its sockets
    /// held open. Those taken after are forwarded.
    pub fn silence(&self) {
        self.shared.silenced.fetch_add(1, Ordering::SeqCst);
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::SeqCst);
        for socket in self.shared.held.lock().unwrap().drain(..) {
            let _ = socket.shutdown(Shutdown::Both);
        }
        // A connection of its own wakes the thread taking connections.
        drop(TcpStream::connect(("127.0.0.1", self.port)));
        if let Some(accepting) = self.accepting.take() {
            let _ = accepting.join();
        }
    }
}

/// Takes the connections of `listener`, each forwarded on threads of its
/// own, until the relay is dropped.
fn take_all(listener: &TcpListener, shared: &Arc<Shared>) {
    for taken in listener.incoming() {
        if shared.stopped.load(Ordering::SeqCst) {
            return;
        }
        let Ok(front) = taken else { continue };
        let to = *shared.to.lock().unwrap();
        let generation = shared.silenced.load(Ordering::SeqCst);
        shared.held.lock().unwrap().push(front.try_clone().unwrap());
        // A member down drops the packets of a connection to it, so one
        // that cannot be forwarded is held open and silent.
        let Ok(back) = TcpStream::connect(to) else { continue };
        shared.held.lock().unwrap().push(back.try_clone().unwrap());
        for (from, into) in [(front.try_clone().unwrap(), back.try_clone().unwrap()), (back, front)] {
            let pumping = Arc::clone(shared);
            std::thread::spawn(move || pump(from, into, &pumping, generation));
        }
    }
}

/// Copies what `from` sends to `into`, until either fails or ends, or the
/// relay silences the connection. Neither end is closed.
fn pump(mut from: TcpStream, mut into: TcpStream, shared: &Shared, generation: u64) {
    let mut bytes = [0_u8; 16 * 1024];
    loop {
        let Ok(read) = from.read(&mut bytes) else { return };
        let silenced = shared.silenced.load(Ordering::SeqCst) > generation;
        if read == 0 || silenced || shared.stopped.load(Ordering::SeqCst) {
            return;
        }
        if into.write_all(bytes.get(..read).unwrap_or_default()).is_err() {
            return;
        }
    }
}
