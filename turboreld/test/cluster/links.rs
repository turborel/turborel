//! Links that a test cuts. A link listens on a port of its own and passes
//! each connection's bytes to its target, both ways, until it is cut: its
//! connections are then shut and new ones refused, as a network that
//! parts the nodes, until it is joined again.

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A link from a port of its own to a target port.
pub struct Link {
    /// The port it listens on.
    pub port: u16,
    cut: Arc<AtomicBool>,
    open: Arc<Mutex<Vec<TcpStream>>>,
}

impl Link {
    /// A link to `target` on loopback, listening at once.
    pub fn to(target: u16) -> Link {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (cut, open) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(Vec::new())));
        let (cutting, held) = (Arc::clone(&cut), Arc::clone(&open));
        std::thread::spawn(move || {
            for incoming in listener.incoming() {
                let Ok(from) = incoming else { continue };
                if cutting.load(Ordering::Acquire) {
                    drop(from);
                    continue;
                }
                // The nodes listen at the loopback address itself, so a
                // link dials the address its target is bound to.
                let Ok(to) = TcpStream::connect(("127.0.0.1", target)) else { continue };
                // As the nodes' own ends do, so a piece passed on never waits
                // for a delayed acknowledgement (`relay.rs` of the test
                // support crate).
                drop((from.set_nodelay(true), to.set_nodelay(true)));
                held.lock().unwrap().extend([from.try_clone().unwrap(), to.try_clone().unwrap()]);
                pass(from.try_clone().unwrap(), to.try_clone().unwrap());
                pass(to, from);
            }
        });
        Link { port, cut, open }
    }

    /// Cuts it: its connections shut, new ones refused.
    pub fn cut(&self) {
        self.cut.store(true, Ordering::Release);
        for stream in self.open.lock().unwrap().drain(..) {
            // A connection closed already has nothing to shut.
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    /// Joins it again.
    pub fn join(&self) {
        self.cut.store(false, Ordering::Release);
    }
}

/// Passes `from`'s bytes to `to` on a thread of its own until either
/// closes.
fn pass(mut from: TcpStream, mut to: TcpStream) {
    std::thread::spawn(move || {
        from.set_read_timeout(Some(Duration::from_secs(600))).unwrap();
        let mut buffer = vec![0_u8; 64 << 10];
        loop {
            match from.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    if to.write_all(&buffer[..n]).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    if e.kind() != ErrorKind::Interrupted {
                        break;
                    }
                }
            }
        }
        let _ = to.shutdown(Shutdown::Both);
        let _ = from.shutdown(Shutdown::Both);
    });
}
