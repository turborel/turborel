//! \[EXTENSION\] Each range's writer reached through any node of a cluster
//! (RULES.md D3610). A connection names its range, and a node that does
//! not write the range refuses it with SQLSTATE 08T03, naming the node
//! that does, which is connected to then. So a client is told only some
//! nodes of the cluster, a log node's address among them, and finds every
//! writer, wherever a writer is started or moved. The writer last found
//! for each range is asked first the next time.

use std::collections::BTreeMap;
use std::net::TcpStream;
use std::sync::{Arc, Mutex, PoisonError};

use turborel_protocol::Failure;

use super::Connect;
use crate::connection::{self, Connection, Mechanism, in_the_clear};
use crate::failover::sent_on;
use crate::target::Target;
use crate::timeouts::{Timeouts, tcp_to};
use crate::told::Offer;

/// \[DESIGN\] The most times one connection is sent on to another node
/// before it fails. A node sends a client to the writer its range's claim
/// names, so one send reaches it unless the writer moved meanwhile.
const SENDS: u32 = 3;

/// \[EXTENSION\] What makes the mechanism each connection proves its user
/// by.
pub type Proof = Arc<dyn Fn() -> Box<dyn Mechanism> + Send + Sync>;

/// A connection to the server at `address` over TCP, as
/// `connection::connect` makes one, asking what `offer` asks.
fn connect_offering(
    address: &str,
    (user, mechanism): (&str, &mut dyn Mechanism),
    offer: Offer,
) -> connection::Result<Connection<TcpStream>> {
    in_the_clear(mechanism)?;
    let timeouts = Timeouts::default();
    let stream = tcp_to(address, timeouts.connect)?;
    let set_up = |e: std::io::Error| connection::failed(&format!("[DESIGN] cannot set the connection up: {e}"));
    stream.set_nodelay(true).map_err(set_up)?;
    let server = stream.peer_addr().map_err(set_up)?;
    Ok(Connection::open_within_offering(stream, (user, mechanism), (timeouts, offer))?.reached_by(Target::Tcp(server)))
}

/// A connection to range `range`'s writer, asked of the node at `address`
/// first and sent on as a node says, with the address of the node that
/// served it.
fn reached(address: &str, range: u64, (user, proof): (&str, &Proof)) -> connection::Result<(Connection<TcpStream>, String)> {
    let (mut at, mut sends) = (address.to_owned(), 0_u32);
    loop {
        let mut mechanism = proof();
        match connect_offering(at.as_str(), (user, mechanism.as_mut()), Offer::default().range(range)) {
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
/// tells, signing `user` in by a mechanism `proof` makes. A node that
/// cannot be reached, or refuses otherwise, is passed for the next.
pub fn through(nodes: Vec<String>, user: &str, proof: Proof) -> Connect {
    let found: Mutex<BTreeMap<u64, String>> = Mutex::default();
    let user = user.to_owned();
    Arc::new(move |range| {
        let known = found.lock().unwrap_or_else(PoisonError::into_inner).get(&range).cloned();
        let mut last: Option<Failure> = None;
        for address in known.iter().chain(nodes.iter()) {
            match reached(address, range, (&user, &proof)) {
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
