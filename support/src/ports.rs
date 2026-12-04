//! Ports for the members of replica groups that tests start (RULES.md
//! D3230). A member is named by `localhost` and a port fixed before it
//! starts, as every member must know the others' addresses, so the port
//! cannot be the one the system chooses as the member listens.
//!
//! A port the system chose for a listener of port 0, let go, and listened
//! on again later raced every socket of the machine. The system gives its
//! connections their own ports from that same range, so any test's client
//! could take a member's port in between, and a member's start failed with
//! "Address already in use". The ports here come from below that range on
//! each of the three platforms, where no system choice lands. Each is
//! held, on 127.0.0.1 and on ::1 both, as `localhost` may name either,
//! until its member is about to listen (`release`). A process tries them
//! from a place of its own, as its number spreads it, and never gives one
//! twice, so neither another test of the process nor another test process
//! takes it meanwhile.

use std::io::ErrorKind;
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU16, Ordering};

/// The first port `ports` gives, below the range the system gives a
/// listener or a connection of port 0 from on Linux (32768), macOS and
/// Windows (49152).
pub const FIRST_PORT: u16 = 20_000;

/// The ports `ports` gives a process from, apart from another test
/// process's as the process number spreads them, all below 32768.
pub const PORTS_EACH: u16 = 12_000;

/// How far apart the places of two processes are. 97 places of 120 ports
/// fit within `PORTS_EACH`.
const PLACE: u16 = 120;

/// How many places processes are spread over.
const PLACES: u32 = 97;

/// The port `ports` tries next, in this process.
static NEXT: AtomicU16 = AtomicU16::new(0);

/// The ports given and not yet released, each with its listeners.
static HELD: Mutex<Vec<(u16, Vec<TcpListener>)>> = Mutex::new(Vec::new());

/// The listeners that hold `port` on both loopback addresses, if both are
/// free. A machine with no IPv6 loopback holds it on 127.0.0.1 alone.
fn hold(port: u16) -> Option<Vec<TcpListener>> {
    let v4 = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).ok()?;
    match TcpListener::bind((Ipv6Addr::LOCALHOST, port)) {
        Ok(v6) => Some(vec![v4, v6]),
        Err(e) => (e.kind() == ErrorKind::AddrNotAvailable).then(|| vec![v4]),
    }
}

/// The port of the place `n`, counted from where this process begins.
fn port_at(n: u16) -> u16 {
    let place = u16::try_from(std::process::id() % PLACES).unwrap_or_default();
    FIRST_PORT.wrapping_add(place.wrapping_mul(PLACE).wrapping_add(n) % PORTS_EACH)
}

/// `count` ports free now on both loopback addresses, each held until
/// `release` lets it go for its member to listen on.
///
/// # Panics
///
/// If every port of the range is tried and too few are free.
#[must_use]
pub fn ports(count: usize) -> Vec<u16> {
    let mut found = Vec::new();
    for _ in 0..PORTS_EACH {
        if found.len() == count {
            break;
        }
        let port = port_at(NEXT.fetch_add(1, Ordering::Relaxed));
        if let Some(listeners) = hold(port) {
            HELD.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((port, listeners));
            found.push(port);
        }
    }
    assert_eq!(found.len(), count, "too few free ports from {FIRST_PORT}");
    found
}

/// Lets go of `port`, held since `ports` gave it, for its member to listen
/// on. A port not held is passed over, so a member started again on its
/// own port releases nothing.
pub fn release(port: u16) {
    HELD.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|(p, _)| *p != port);
}
