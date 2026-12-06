//! A relay of TCP connections, the stable address of a replica group's
//! member in tests of its links (RULES.md D1621). It forwards each
//! connection it takes to the address it is pointed at as it takes it. It
//! never carries a connection's end. A connection closed or reset at one
//! end goes silent at the other, never closed, and frames sent into it are
//! lost, as when a member's old address drops every packet. A member made
//! again at a new address is pointed at (`point`), and the connections
//! to its old one stay silent. `silence` makes every connection through it
//! silent at once, both ways. `delay` holds each byte it carries, both
//! ways, for a while before it is passed on, as a link between distant
//! members does (RULES.md D4060).

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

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
    /// The milliseconds each byte read is held before it is passed on.
    delay: AtomicU64,
}

impl Relay {
    /// A relay forwarding to `to`.
    pub fn new(to: SocketAddr) -> Relay {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let shared = Arc::new(Shared {
            to: Mutex::new(to),
            held: Mutex::default(),
            silenced: AtomicU64::new(0),
            stopped: AtomicBool::new(false),
            delay: AtomicU64::new(0),
        });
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

    /// Holds each byte read from now on for `delay` before it is passed
    /// on, both ways, on every connection through it. Bytes are passed on
    /// in the order read, so a connection's throughput is kept and only its
    /// round trip grows, by twice `delay`.
    pub fn delay(&self, delay: Duration) {
        self.shared.delay.store(u64::try_from(delay.as_millis()).unwrap(), Ordering::SeqCst);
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
        // The members set TCP_NODELAY on their ends (RULES.md D1621), so the
        // relay sets it on its own. Otherwise each piece it passes on waits
        // under Nagle's algorithm for the acknowledgement of the one before,
        // which a delayed acknowledgement holds up to 200 ms on Windows, and
        // the round trips the members measure through it grow far past a
        // real link's, lengthening the silence they keep (D4060).
        drop(front.set_nodelay(true));
        let to = *shared.to.lock().unwrap();
        let generation = shared.silenced.load(Ordering::SeqCst);
        shared.held.lock().unwrap().push(front.try_clone().unwrap());
        // A member down drops the packets of a connection to it, so one
        // that cannot be forwarded is held open and silent.
        let Ok(back) = TcpStream::connect(to) else { continue };
        drop(back.set_nodelay(true));
        shared.held.lock().unwrap().push(back.try_clone().unwrap());
        for (from, into) in [(front.try_clone().unwrap(), back.try_clone().unwrap()), (back, front)] {
            let (pumping, passing) = (Arc::clone(shared), Arc::clone(shared));
            let (held, due) = channel();
            std::thread::spawn(move || pump(from, &held, &pumping, generation));
            std::thread::spawn(move || pass(into, &due, &passing, generation));
        }
    }
}

/// Reads what `from` sends and holds it in `held`, each read with when it
/// is due to be passed on, until it fails or ends, or the relay silences
/// the connection. Neither end is closed.
fn pump(mut from: TcpStream, held: &Sender<(Instant, Vec<u8>)>, shared: &Shared, generation: u64) {
    let mut bytes = [0_u8; 16 * 1024];
    loop {
        let Ok(read) = from.read(&mut bytes) else { return };
        if read == 0 || silent(shared, generation) {
            return;
        }
        let due = Instant::now().checked_add(Duration::from_millis(shared.delay.load(Ordering::SeqCst))).unwrap();
        if held.send((due, bytes.get(..read).unwrap_or_default().to_vec())).is_err() {
            return;
        }
    }
}

/// Passes what `due` holds on to `into`, each once it is due, until a
/// write fails, the reading ends, or the relay silences the connection.
fn pass(mut into: TcpStream, due: &Receiver<(Instant, Vec<u8>)>, shared: &Shared, generation: u64) {
    while let Ok((at, bytes)) = due.recv() {
        std::thread::sleep(at.saturating_duration_since(Instant::now()));
        if silent(shared, generation) || into.write_all(&bytes).is_err() {
            return;
        }
    }
}

/// Whether a connection of `generation` is silenced, or the relay dropped.
fn silent(shared: &Shared, generation: u64) -> bool {
    shared.silenced.load(Ordering::SeqCst) > generation || shared.stopped.load(Ordering::SeqCst)
}
