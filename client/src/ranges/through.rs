//! \[EXTENSION\] Each range's writer reached through any node of a cluster
//! (RULES.md D3610). A connection names its range, and a node that does
//! not write the range refuses it with SQLSTATE 08T03, naming the node
//! that does, which is connected to then. So a client is told only some
//! nodes of the cluster, a log node's address among them, and finds every
//! writer, wherever a writer is started or moved. The writer last found
//! for each range is asked first the next time. Each node is reached as a
//! `Reach` says, over TLS or in the clear, so a connection to a range is
//! secured and proved as any other of the client.

use std::collections::BTreeMap;
use std::net::ToSocketAddrs;
use std::sync::{Arc, Mutex, PoisonError};

use turborel::error::SqlState;
use turborel_protocol::Failure;

use super::Connect;
use crate::agent::Connected;
use crate::connection::{self, Mechanism};
use crate::failover::sent_on;
use crate::target::{Target, connect_offering, connect_preferring};
use crate::timeouts::Timeouts;
use crate::told::Offer;

/// \[DESIGN\] The most times one connection is sent on to another node
/// before it fails. A node sends a client to the writer its range's claim
/// names, so one send reaches it unless the writer moved meanwhile.
const SENDS: u32 = 3;

/// \[EXTENSION\] What makes the mechanism each connection proves its user
/// by.
pub type Proof = Arc<dyn Fn() -> Box<dyn Mechanism> + Send + Sync>;

/// \[EXTENSION\] How the node at an address, a host and port, is reached:
/// a target of each address the host has, in the order tried, over TLS or
/// plain TCP, and whether TLS whose handshake fails is tried again over
/// plain TCP.
pub type Reach = Arc<dyn Fn(&str) -> connection::Result<(Vec<Target>, bool)> + Send + Sync>;

/// \[EXTENSION\] A `Reach` of every node over plain TCP, as the cluster's
/// own links go where they run in the clear. A password is never proved
/// over it.
pub fn in_the_clear() -> Reach {
    Arc::new(|address: &str| {
        let found = address.to_socket_addrs().map_err(|e| connection::failed(&format!("[DESIGN] cannot find {address}: {e}")))?;
        Ok((found.map(Target::Tcp).collect(), false))
    })
}

/// \[EXTENSION\] A `Reach` of every node over TLS of `config`, each
/// verified for the host its address names, or for the name `named` gives
/// the one address it names, as a server name given for a node is.
#[cfg(feature = "tls")]
pub fn secured(config: Arc<rustls::ClientConfig>, named: Option<(String, String)>) -> Reach {
    let clear = in_the_clear();
    Arc::new(move |address: &str| {
        let (plain, _) = clear(address)?;
        let given = named.as_ref().filter(|(of, _)| of == address).map(|(_, name)| name.clone());
        let host = || match crate::failover::host_of(address) {
            Some(crate::settings::Host::Tcp(name, _)) => Some(name),
            _ => None,
        };
        let name = given.or_else(host).ok_or_else(|| connection::failed(&format!("[DESIGN] {address} names no host")))?;
        let secured = plain.into_iter().filter_map(|target| match target {
            Target::Tcp(at) => Some(Target::Tls(at, name.clone(), Arc::clone(&config))),
            #[cfg(any(unix, windows))]
            Target::Local(_) => None,
            Target::Tls(..) => None,
        });
        Ok((secured.collect(), false))
    })
}

/// A connection to the node at `address`, reached as `reach` says, asking
/// what `offer` asks. Each target is tried in turn until one is connected
/// to or refuses, as a refusal is the node's answer.
fn connect_at(
    address: &str,
    (user, mechanism): (&str, &mut dyn Mechanism),
    (reach, offer): (&Reach, Offer),
) -> connection::Result<Connected> {
    let (targets, preferring) = reach(address)?;
    let connect = if preferring { connect_preferring } else { connect_offering };
    let mut last = connection::failed(&format!("[DESIGN] {address} has no address"));
    for target in &targets {
        match connect(target, (user, &mut *mechanism), (Timeouts::default(), offer.clone())) {
            Err(failure) if failure.sqlstate == SqlState::CONNECTION_FAILURE.as_str() => last = failure,
            done => return done,
        }
    }
    Err(last)
}

/// A connection to range `range`'s writer, asked of the node at `address`
/// first and sent on as a node says, with the address of the node that
/// served it.
fn reached(address: &str, range: u64, (user, reach, proof): (&str, &Reach, &Proof)) -> connection::Result<(Connected, String)> {
    let (mut at, mut sends) = (address.to_owned(), 0_u32);
    loop {
        let mut mechanism = proof();
        match connect_at(at.as_str(), (user, mechanism.as_mut()), (reach, Offer::default().range(range))) {
            Ok(connected) => return Ok((connected, at)),
            Err(failure) => {
                let next = sent_on(&failure).filter(|_| sends < SENDS);
                at = next.ok_or(failure)?;
                sends = sends.saturating_add(1);
            }
        }
    }
}

/// \[EXTENSION\] A `Connect` that reaches each range's writer through the
/// nodes `nodes`, each a host and port, as the module's documentation
/// tells, each node reached as `reach` says, signing `user` in by a
/// mechanism `proof` makes. A node that cannot be reached, or refuses
/// otherwise, is passed for the next.
pub fn through(nodes: Vec<String>, user: &str, (reach, proof): (Reach, Proof)) -> Connect {
    let found: Mutex<BTreeMap<u64, String>> = Mutex::default();
    let user = user.to_owned();
    Arc::new(move |range| {
        let known = found.lock().unwrap_or_else(PoisonError::into_inner).get(&range).cloned();
        let mut last: Option<Failure> = None;
        for address in known.iter().chain(nodes.iter()) {
            match reached(address, range, (&user, &reach, &proof)) {
                Ok((connected, at)) => {
                    found.lock().unwrap_or_else(PoisonError::into_inner).insert(range, at);
                    return Ok(connected);
                }
                Err(failure) => last = Some(failure),
            }
        }
        Err(last.unwrap_or_else(|| connection::failed("[EXTENSION] RULES.md D3610: no node of the cluster is named")))
    })
}
