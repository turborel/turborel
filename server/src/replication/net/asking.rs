//! \[EXTENSION\] A client's link to a node of the cluster's services
//! (RULES.md D3103). It is blocking, as a database's log and file system
//! ask from its own threads and wait for the answer. The link is made as
//! it is first asked over, secured by the member TLS the client's settings
//! name, and made again after it failed. A request whose link fails is
//! not asked again here, as it may have been taken, so the caller, which
//! knows whether asking again is safe, decides.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, StreamOwned};
use turborel::db::Database;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel_replication::service::{Answer, Request};

use super::super::member_tls::Security;
use super::frames::{read_message_blocking, write_message_blocking};
use super::host_and_port;
use super::hub::SERVICE_HELLO;

/// \[EXTENSION\] The TLS of `db`'s links to the cluster's nodes, as its
/// member TLS settings say, or none if REPLICATION.TLS is OFF.
///
/// # Errors
///
/// As the member TLS's files are taken.
pub fn client_tls(db: &Database) -> Result<Option<Arc<ClientConfig>>> {
    Ok(Security::of(db)?.map(|security| Arc::clone(security.connector().config())))
}

/// \[EXTENSION\] The DER of the certificate `db`'s links present, from
/// which a node of the cluster reads the ranges it is bound to (RULES.md
/// D3590), or none if REPLICATION.TLS is OFF.
///
/// # Errors
///
/// As the member TLS's files are taken.
pub fn own_certificate(db: &Database) -> Result<Option<Vec<u8>>> {
    Ok(Security::of(db)?.map(|security| security.own_certificate()))
}

/// A link, secured or not.
enum Link {
    Plain(TcpStream),
    Secured(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Link {
    /// Its connection, beneath any security.
    fn tcp(&self) -> &TcpStream {
        match self {
            Link::Plain(stream) => stream,
            Link::Secured(stream) => &stream.sock,
        }
    }

    /// Its stream to read and write.
    fn stream(&mut self) -> &mut dyn ReadWrite {
        match self {
            Link::Plain(stream) => stream,
            Link::Secured(stream) => &mut **stream,
        }
    }
}

/// What a link reads and writes.
trait ReadWrite: Read + Write {}

impl<S: Read + Write> ReadWrite for S {}

/// \[EXTENSION\] What asks one node of the cluster, a link to it or, in a
/// simulator, the node's handler behind the simulator's network.
pub trait Ask: Send + Sync {
    /// The node's answer to `request`.
    ///
    /// # Errors
    ///
    /// SQLCODE -919, SQLSTATE 08006, if no answer came, when the request
    /// may have been taken.
    fn ask(&self, request: &Request) -> Result<Answer>;
    /// The node's address, as errors name it.
    fn address(&self) -> &str;
    /// \[EXTENSION\] What its link shows, as INFORMATION_SCHEMA.CLUSTER_NODES
    /// tells it (RULES.md D3551). The default, a simulator's, knows nothing
    /// of a link.
    fn seen(&self) -> LinkSeen {
        LinkSeen::default()
    }
    /// \[EXTENSION\] The node's answer to `request`, as `ask` gives it, its
    /// answer awaited `times` as long, as for work longer than a request's,
    /// a copy of a range (RULES.md D3730). The default, a simulator's,
    /// waits as `ask` does.
    ///
    /// # Errors
    ///
    /// As `ask`.
    fn ask_patiently(&self, request: &Request, _times: u32) -> Result<Answer> {
        self.ask(request)
    }
}

/// \[EXTENSION\] What a link to a node of the cluster shows (RULES.md
/// D3551).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinkSeen {
    /// Whether it is up, its last request answered over it.
    pub up: bool,
    /// When an answer last came over it, if one has.
    pub heard: Option<Instant>,
}

impl LinkSeen {
    /// What `self` and `other`, two links to one node, show of it
    /// together, up if either is and heard as lately as either was.
    #[must_use]
    pub fn and(self, other: LinkSeen) -> LinkSeen {
        LinkSeen { up: self.up || other.up, heard: self.heard.max(other.heard) }
    }
}

impl Ask for Asking {
    fn ask(&self, request: &Request) -> Result<Answer> {
        Asking::ask(self, request)
    }
    fn address(&self) -> &str {
        Asking::address(self)
    }
    fn seen(&self) -> LinkSeen {
        LinkSeen { up: self.up.load(Ordering::Acquire), heard: *self.heard.lock().unwrap_or_else(PoisonError::into_inner) }
    }
    fn ask_patiently(&self, request: &Request, times: u32) -> Result<Answer> {
        self.ask_waiting(request, self.patience(times))
    }
}

/// \[EXTENSION\] A link to one node.
pub struct Asking {
    address: String,
    tls: Option<Arc<ClientConfig>>,
    wait: Duration,
    link: Mutex<Option<Link>>,
    /// Whether its last request was answered, so the link is up, kept
    /// apart from `link`, which a request holds while it waits.
    up: AtomicBool,
    /// When an answer last came.
    heard: Mutex<Option<Instant>>,
}

/// The error of a link that failed, so its request may or may not have
/// been taken.
fn failed(address: &str, why: &dyn std::fmt::Display) -> SqlError {
    SqlError::new(Code::Connection, format!("[EXTENSION] RULES.md D3103: the link to {address} failed: {why}"))
        .with_state(SqlState::CONNECTION_FAILURE)
}

impl Asking {
    /// \[EXTENSION\] The link to the node at `address`, `host:port`,
    /// secured by `tls` if given, each read and write waiting `wait` at
    /// most.
    pub fn new(address: String, tls: Option<Arc<ClientConfig>>, wait: Duration) -> Asking {
        Asking { address, tls, wait, link: Mutex::new(None), up: AtomicBool::new(false), heard: Mutex::new(None) }
    }

    /// How long an answer `ask_patiently` asks for is awaited, `times` a
    /// request's wait (RULES.md D3730, D3923).
    pub(crate) fn patience(&self, times: u32) -> Duration {
        self.wait.saturating_mul(times)
    }

    /// \[EXTENSION\] Its node's address.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// \[EXTENSION\] The node's answer to `request`. The link is dropped
    /// if it fails, and made again at the next.
    ///
    /// # Errors
    ///
    /// SQLCODE -919, SQLSTATE 08006, if the link cannot be made or fails,
    /// when the request may have been taken; -910 if the address is
    /// malformed.
    pub fn ask(&self, request: &Request) -> Result<Answer> {
        self.ask_waiting(request, self.wait)
    }

    /// `ask`, its answer awaited `wait` at most.
    fn ask_waiting(&self, request: &Request, wait: Duration) -> Result<Answer> {
        let frame = request.encode()?;
        let mut held = self.link.lock().unwrap_or_else(PoisonError::into_inner);
        if held.is_none() {
            let made = self.connect();
            if made.is_err() {
                self.up.store(false, Ordering::Release);
            }
            *held = Some(made?);
        }
        let Some(link) = held.as_mut() else { return Err(failed(&self.address, &"no link")) };
        let exchanged = if wait == self.wait {
            exchange(link.stream(), &frame)
        } else {
            // Awaited longer this once, and as long as any after.
            link.tcp()
                .set_read_timeout(Some(wait))
                .and_then(|()| exchange(link.stream(), &frame))
                .and_then(|answer| link.tcp().set_read_timeout(Some(self.wait)).map(|()| answer))
        };
        self.up.store(exchanged.is_ok(), Ordering::Release);
        match exchanged {
            Ok(answer) => {
                *self.heard.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
                Answer::decode(&answer)
            }
            Err(e) => {
                *held = None;
                Err(failed(&self.address, &e))
            }
        }
    }

    /// \[EXTENSION\] Drops its link, so the next request makes another.
    pub fn drop_link(&self) {
        *self.link.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.up.store(false, Ordering::Release);
    }

    /// A new link, its hello written.
    fn connect(&self) -> Result<Link> {
        let (host, port) = host_and_port(&self.address)?;
        let addresses = (host.as_str(), port).to_socket_addrs().map_err(|e| failed(&self.address, &e))?;
        let mut last = None;
        let mut made = None;
        for address in addresses {
            match TcpStream::connect_timeout(&address, self.wait) {
                Ok(stream) => {
                    made = Some(stream);
                    break;
                }
                Err(e) => last = Some(e),
            }
        }
        let stream =
            made.ok_or_else(|| failed(&self.address, &last.map_or_else(|| "it names no address".to_owned(), |e| e.to_string())))?;
        let timed = |e: std::io::Error| failed(&self.address, &e);
        stream.set_read_timeout(Some(self.wait)).map_err(timed)?;
        stream.set_write_timeout(Some(self.wait)).map_err(timed)?;
        stream.set_nodelay(true).map_err(timed)?;
        let mut link = match &self.tls {
            Some(tls) => {
                let name = ServerName::try_from(host).map_err(|e| failed(&self.address, &e))?;
                let connection = ClientConnection::new(Arc::clone(tls), name).map_err(|e| failed(&self.address, &e))?;
                Link::Secured(Box::new(StreamOwned::new(connection, stream)))
            }
            None => Link::Plain(stream),
        };
        let mut hello = SERVICE_HELLO.to_vec();
        hello.extend_from_slice(&0_u32.to_le_bytes());
        let linked = link.stream();
        linked.write_all(&hello).and_then(|()| linked.flush()).map_err(timed)?;
        Ok(link)
    }
}

/// Writes `frame` and reads the answer's, each a message of as many pieces
/// as its length needs (RULES.md D3304).
fn exchange(stream: &mut dyn ReadWrite, frame: &[u8]) -> std::io::Result<Vec<u8>> {
    write_message_blocking(stream, frame)?;
    read_message_blocking(stream)
}
