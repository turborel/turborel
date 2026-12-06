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
//! until its member is about to listen (`release`).
//!
//! The range is cut into places of 120 ports. A process claims a place
//! by holding its first port for as long as it lives, and gives ports
//! from places it claimed alone, never one twice. So no other test
//! process takes a port a member let go, as when it is stopped and started
//! again, or between its release and its listening. A process ended, its
//! claim ends with it, and no claim outlives it on disk. A process tries
//! places from one of its own first, as its number spreads it.

use std::io::ErrorKind;
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener};
use std::sync::Mutex;

/// The first port `ports` gives, below the range the system gives a
/// listener or a connection of port 0 from on Linux (32768), macOS and
/// Windows (49152).
pub const FIRST_PORT: u16 = 20_000;

/// How many ports `ports` gives from, in places, all below 32768.
pub const PORTS_EACH: u16 = 12_000;

/// How many ports a place holds, its first the claim of the process that
/// gives the rest. 100 places fit within `PORTS_EACH`.
const PLACE: u16 = 120;

/// How many places there are.
const PLACES: u32 = 100;

/// The places this process claimed, each with the listeners of its first
/// port, and the next port of the last to try.
static PLACES_HELD: Mutex<Claimed> = Mutex::new(Claimed { places: Vec::new(), next: PLACE });

/// The ports given and not yet released, each with its listeners.
static HELD: Mutex<Vec<(u16, Vec<TcpListener>)>> = Mutex::new(Vec::new());

/// The places a process claimed (`PLACES_HELD`).
struct Claimed {
    /// Each place claimed, with the listeners that claim it.
    places: Vec<(u16, Vec<TcpListener>)>,
    /// The next port of the last place claimed to try, counted from its
    /// first; `PLACE` once every one was tried.
    next: u16,
}

/// The listeners that hold `port` on both loopback addresses, if both are
/// free. A machine with no IPv6 loopback holds it on 127.0.0.1 alone.
fn hold(port: u16) -> Option<Vec<TcpListener>> {
    let v4 = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).ok()?;
    match TcpListener::bind((Ipv6Addr::LOCALHOST, port)) {
        Ok(v6) => Some(vec![v4, v6]),
        Err(e) => (e.kind() == ErrorKind::AddrNotAvailable).then(|| vec![v4]),
    }
}

/// The port `n` of the place `place`.
fn port_at(place: u16, n: u16) -> u16 {
    FIRST_PORT.wrapping_add(place.wrapping_mul(PLACE)).wrapping_add(n)
}

/// Claims a place no process holds, trying first the one this process's
/// number gives, and gives its number.
fn claim(claimed: &mut Claimed) -> Option<u16> {
    let first = std::process::id() % PLACES;
    for k in 0..PLACES {
        let place = u16::try_from(first.wrapping_add(k) % PLACES).ok()?;
        if claimed.places.iter().any(|(p, _)| *p == place) {
            continue;
        }
        if let Some(listeners) = hold(port_at(place, 0)) {
            claimed.places.push((place, listeners));
            claimed.next = 1;
            return Some(place);
        }
    }
    None
}

/// `count` ports free now on both loopback addresses, from places this
/// process claimed, each held until `release` lets it go for its member to
/// listen on.
///
/// # Panics
///
/// If no place is left to claim and too few ports are free.
#[must_use]
pub fn ports(count: usize) -> Vec<u16> {
    let mut claimed = PLACES_HELD.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut found = Vec::new();
    while found.len() < count {
        let last = claimed.places.last().map(|(p, _)| *p).filter(|_| claimed.next < PLACE);
        let Some(place) = last.or_else(|| claim(&mut claimed)) else { break };
        let port = port_at(place, claimed.next);
        claimed.next = claimed.next.wrapping_add(1);
        if let Some(listeners) = hold(port) {
            HELD.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((port, listeners));
            found.push(port);
        }
    }
    assert_eq!(found.len(), count, "too few free ports from {FIRST_PORT}");
    found
}

/// Whether `port` lies in a place this process claimed, whose first port
/// it holds so no other process gives that place's ports.
#[must_use]
pub fn claims_place_of(port: u16) -> bool {
    let place = port.checked_sub(FIRST_PORT).and_then(|n| n.checked_div(PLACE));
    let claimed = PLACES_HELD.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    claimed.places.iter().any(|(p, _)| Some(*p) == place)
}

/// Lets go of `port`, held since `ports` gave it, for its member to listen
/// on. A port not held is passed over, so a member started again on its
/// own port releases nothing.
pub fn release(port: u16) {
    HELD.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|(p, _)| *p != port);
}
