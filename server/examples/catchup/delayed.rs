//! Links delayed each way, as between machines apart. A proxy in front of
//! each log node takes the reader's connections and opens one to the node
//! for each, and every chunk of bytes read on either side is written on
//! the other once the delay has passed since it was read. So a link gains
//! the delay each way and keeps its rate, as a long link does.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use turborel_replication::ReplicaId;

/// The most bytes read at once on one side.
const CHUNK: usize = 64 << 10;

/// The proxies of a set of log nodes.
pub struct Proxies {
    addresses: BTreeMap<ReplicaId, String>,
}

impl Proxies {
    /// A proxy for each of `nodes`, delaying each way by `delay`.
    pub fn over(nodes: &BTreeMap<ReplicaId, String>, delay: Duration) -> Proxies {
        let addresses = nodes
            .iter()
            .map(|(id, to)| {
                let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                let at = listener.local_addr().unwrap().to_string();
                let to = to.clone();
                std::thread::spawn(move || served(&listener, &to, delay));
                (*id, at)
            })
            .collect();
        Proxies { addresses }
    }

    /// The proxies' addresses, by the node each stands for.
    pub fn addresses(&self) -> BTreeMap<ReplicaId, String> {
        self.addresses.clone()
    }
}

/// Takes each connection `listener` is made, and joins it to one made to
/// `to`, delayed by `delay`.
fn served(listener: &TcpListener, to: &str, delay: Duration) {
    for taken in listener.incoming().flatten() {
        if let Ok(node) = TcpStream::connect(to) {
            joined(taken, node, delay);
        }
    }
}

/// Carries bytes both ways between `a` and `b`, each chunk after `delay`.
fn joined(a: TcpStream, b: TcpStream, delay: Duration) {
    a.set_nodelay(true).unwrap();
    b.set_nodelay(true).unwrap();
    let (a2, b2) = (a.try_clone().unwrap(), b.try_clone().unwrap());
    carried(a, b2, delay);
    carried(b, a2, delay);
}

/// Carries what `from` sends to `to`, each chunk once `delay` passed since
/// it was read, in two threads, one reading and one writing.
fn carried(mut from: TcpStream, mut to: TcpStream, delay: Duration) {
    let (sent, due) = mpsc::channel::<(Instant, Vec<u8>)>();
    std::thread::spawn(move || {
        let mut buffer = vec![0_u8; CHUNK];
        while let Ok(n) = from.read(&mut buffer) {
            if n == 0 || sent.send((Instant::now() + delay, buffer[..n].to_vec())).is_err() {
                break;
            }
        }
    });
    std::thread::spawn(move || {
        for (at, bytes) in due {
            std::thread::sleep(at.saturating_duration_since(Instant::now()));
            if to.write_all(&bytes).is_err() {
                break;
            }
        }
        let _ = to.shutdown(std::net::Shutdown::Both);
    });
}
