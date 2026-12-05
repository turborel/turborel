//! \[DESIGN\] TLS (RULES.md D26, D42). rustls, with its cryptography from
//! aws-lc-rs, secures a listener's connections.
//!
//! A client may speak TLS or not on the same port. A TLS record of a
//! handshake begins with the byte 22 (RFC 8446 §5.1), and no message of the
//! native protocol does, so the first byte tells them apart. With TLS
//! offered, a client without it is served in the clear. With TLS required,
//! it is refused (SQLSTATE 08004), and told why. The handshake runs in the
//! connection's own task, so a slow client never holds up the others. After
//! it, the worker answering a request reads and writes the session itself,
//! as it does a socket in the clear (`tls/direct.rs`, RULES.md D230).
//!
//! It takes TLS 1.3 alone, or TLS 1.2 too, as SERVER.TLS_LEAST_VERSION
//! says, and agrees keys by the groups of SERVER.TLS_KEY_EXCHANGE, in their
//! order, a hybrid of X25519 and ML-KEM first by default (`tls/offer.rs`).
//! A replica's links take TLS 1.3 alone (RULES.md D2755 to D2757). Its
//! certificate may be signed by RSA, ECDSA, Ed25519 or ML-DSA, each key
//! loaded by aws-lc-rs's signing keys, one of ML-DSA served over TLS 1.3
//! alone (RULES.md D2759). With SERVER.TLS_CLIENT_CA, a client may present a certificate, verified
//! against those authorities (rustls's `WebPkiClientVerifier`). Its
//! subject's common name is then known to the authenticators
//! (`Peer::certificate`, `certificate.rs`). One presenting none is served
//! as without SERVER.TLS_CLIENT_CA. One presenting a certificate those
//! authorities do not verify fails its handshake.
//!
//! Each connection secured knows its channel bindings, for
//! SCRAM-SHA-256-PLUS (`scram.rs`). One is `tls-server-end-point` of the
//! certificate it was presented [RFC 5929 §4] (`Peer::end_point`). It is
//! computed once as the files are taken, and kept beside the configuration
//! they make, so a connection has the binding of the very certificate its
//! handshake presented. The other, over TLS 1.3, is `tls-exporter` [RFC
//! 9266 §2] (`Peer::exporter`). It is the keying material its session
//! exports, of the label RFC 9266 registers and an empty context. Over TLS
//! 1.2 there is no `tls-exporter`, because RFC 9266 §2 defines it there
//! only with the extended master secret, which rustls does not report.
//! rustls never renegotiates, which RFC 9266 §4.2 forbids of it.
//!
//! Its files are taken again without a restart (`Tls::reload`), with what
//! it offers. That is done when the settings naming them change, as the next connection is
//! secured, and when the program asks, as `turboreld` does on SIGHUP. The
//! connections after are secured by the new ones, and those secured go on
//! as they are. A reload that fails keeps the files it had, and is told
//! (`Event::TlsReloadFailed`).
//!
//! What it took of SERVER.TLS_CLIENT_CA is kept beside the configuration
//! (`Authorities`), so INFORMATION_SCHEMA.SERVER shows the digest of the
//! file as read, the authorities it holds and when it was taken, and a
//! reload tells the digest (RULES.md D3525). An operator compares it with
//! the file's SHA-256 to know the server took the file now in place.

mod alt_names;
mod direct;
mod offer;
mod usage;

use std::io;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::task::{Context, Poll};

use aws_lc_rs::digest::{SHA256, digest};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::WebPkiClientVerifier;
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use tokio_rustls::TlsAcceptor;

use turborel::clock::{Clock, SystemClock};
use turborel::db::Database;
use turborel::diagnostics::Event;
use turborel::files::Noted;
use turborel::plugin::package::hex;
use turborel_protocol::scram::{EXPORTER_BYTES, EXPORTER_LABEL, end_point};

use crate::settings::{self, TLS_CERTIFICATE, TLS_CLIENT_CA, TLS_KEY};
use crate::transport::{Direct, Transport};

pub use alt_names::uri_names;
pub use offer::Offer;
/// The one common name of a certificate's subject, as the protocol's DER
/// reading finds it (RULES.md D43).
pub use turborel_protocol::der::{common_name, not_before};
pub use usage::{CLIENT_AUTH, SERVER_AUTH, Usage, extended_key_usage};

/// \[DESIGN\] The first byte of a TLS record of a handshake, its content
/// type handshake(22) [RFC 8446 §5.1].
const HANDSHAKE: u8 = 22;

/// What a connection is, once its first byte is read.
pub enum Secured {
    /// Secured by TLS, with what its handshake tells.
    Tls(Box<dyn Transport>, Handshaken),
    /// In the clear.
    Plain(Box<dyn Transport>),
}

/// A connection TLS could not secure, as it closed before a byte or its
/// handshake failed. The stream is given back, any alert sent on it, so
/// the server closes it as it closes any other, reading what the client
/// still sends first (`transport/ending.rs`, RULES.md D3090).
pub struct Unsecured {
    /// Why it failed.
    pub why: io::Error,
    /// The stream, below TLS.
    pub transport: Box<dyn Transport>,
}

/// What a connection's TLS handshake tells its authenticators (`Peer`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Handshaken {
    /// The common name of the certificate its client presented, verified,
    /// if any (`Peer::certificate`).
    pub certificate: Option<String>,
    /// \[EXTENSION\] The notBefore of that certificate, seconds from the
    /// Unix epoch (`Peer::issued`, RULES.md D3021).
    pub issued: Option<i64>,
    /// The channel binding `tls-server-end-point` of the server's
    /// certificate, if it defines one (`Peer::end_point`).
    pub end_point: Option<Vec<u8>>,
    /// The channel binding `tls-exporter` of the connection, over TLS 1.3
    /// (`Peer::exporter`).
    pub exporter: Option<Vec<u8>>,
}

/// The channel binding `tls-exporter` of `connection` [RFC 9266 §2]. It is
/// its keying material of the label `EXPORTER_LABEL`, a zero-length context
/// and `EXPORTER_BYTES` bytes. It is none but over TLS 1.3.
fn exporter(connection: &rustls::ServerConnection) -> Option<Vec<u8>> {
    if connection.protocol_version() != Some(rustls::ProtocolVersion::TLSv1_3) {
        return None;
    }
    connection.export_keying_material(vec![0_u8; EXPORTER_BYTES], EXPORTER_LABEL, Some(&[])).ok()
}

/// The files TLS is taken from, and what it offers, as the settings name
/// them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Files {
    /// The PEM file of the server's certificate chain, its own first.
    pub chain: String,
    /// The PEM file of its private key.
    pub key: String,
    /// The PEM file of the authorities a client's certificate is verified
    /// against, or empty if none is asked for.
    pub authorities: String,
    /// The versions and key exchange groups it offers.
    pub offer: Offer,
}

impl Files {
    /// The files `db`'s settings name, SERVER.TLS_CERTIFICATE,
    /// SERVER.TLS_KEY and SERVER.TLS_CLIENT_CA, and what they offer.
    pub fn of(db: &Database) -> Files {
        Files {
            chain: settings::text(db, TLS_CERTIFICATE),
            key: settings::text(db, TLS_KEY),
            authorities: settings::text(db, TLS_CLIENT_CA),
            offer: Offer::of(db),
        }
    }

    /// Each file named.
    fn named(&self) -> Vec<&str> {
        [&self.chain, &self.key, &self.authorities].into_iter().map(String::as_str).filter(|f| !f.is_empty()).collect()
    }
}

/// Where a TLS's files are named. It holds the database whose settings name
/// them, and the files it last tried to take.
struct Source {
    db: Database,
    tried: Mutex<Files>,
}

/// \[EXTENSION\] A file of authorities as it was taken, as
/// INFORMATION_SCHEMA.SERVER shows SERVER.TLS_CLIENT_CA's and a reload
/// tells it (RULES.md D3525).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Authorities {
    /// The SHA-256 of the file's octets as read, in lower-case hexadecimal,
    /// as `sha256sum` prints it.
    pub digest: String,
    /// The certificates it holds, each an authority.
    pub count: u64,
    /// When it was taken, in microseconds from the Unix epoch, by the
    /// system's clock.
    pub taken: i64,
}

/// A configuration, the channel binding of the certificate it presents,
/// and the client authorities it took. They are taken together, so a
/// connection has the one its handshake presented, though a reload
/// replaces them.
struct Offered {
    config: Arc<ServerConfig>,
    end_point: Option<Vec<u8>>,
    authorities: Option<Authorities>,
}

impl Offered {
    /// `config`, presenting `certificate`, asking for certificates of
    /// `authorities`, if any.
    fn of(config: Arc<ServerConfig>, certificate: &CertificateDer<'_>, authorities: Option<Authorities>) -> Arc<Offered> {
        Arc::new(Offered { config, end_point: end_point(certificate), authorities })
    }
}

/// \[DESIGN\] TLS for a listener's connections.
pub struct Tls {
    offered: RwLock<Arc<Offered>>,
    required: bool,
    /// Its files, shown while they are taken (RULES.md D56).
    notes: Mutex<Vec<Noted>>,
    /// Where its files are named, if it takes them again as they change.
    source: Option<Source>,
}

/// What a lock guards, though a panic poisoned it, because it is replaced
/// whole.
fn whole<T>(locked: std::sync::LockResult<T>) -> T {
    locked.unwrap_or_else(PoisonError::into_inner)
}

/// The configuration of a server whose certificate chain is `chain`, the
/// first its own, and whose private key is `key`, offering what `offer`
/// says. It asks a client for a certificate of `authorities`, if given,
/// and serves one that presents none.
///
/// # Errors
///
/// rustls's, if the key does not fit the certificate or its kind is not
/// one aws-lc-rs signs with, the authorities cannot verify, or `offer`
/// names no version or no group.
pub fn server_config(
    (chain, key): (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>),
    authorities: Option<RootCertStore>,
    offer: &Offer,
) -> Result<Arc<ServerConfig>, rustls::Error> {
    let provider = offer.provider()?;
    let versions = ServerConfig::builder_with_provider(Arc::clone(&provider)).with_protocol_versions(offer.versions()?)?;
    let config = match authorities {
        None => versions.with_no_client_auth(),
        Some(roots) => {
            let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider).allow_unauthenticated().build();
            versions.with_client_cert_verifier(verifier.map_err(|e| rustls::Error::General(e.to_string()))?)
        }
    };
    Ok(Arc::new(config.with_single_cert(chain, key)?))
}

/// \[EXTENSION\] The configuration of a replica's listener (RULES.md D57).
/// It presents `chain` and `key`, and takes only a peer presenting a
/// certificate `authorities` verify, so every frame comes from a member.
/// It takes TLS 1.3 alone, whatever `offer`'s least version, and agrees
/// keys by `offer`'s groups (RULES.md D2755).
///
/// # Errors
///
/// rustls's, as `server_config`'s.
pub fn mutual_config(
    (chain, key): (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>),
    authorities: RootCertStore,
    offer: &Offer,
) -> Result<Arc<ServerConfig>, rustls::Error> {
    let members = offer.for_members();
    let provider = members.provider()?;
    let versions = ServerConfig::builder_with_provider(Arc::clone(&provider)).with_protocol_versions(members.versions()?)?;
    let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(authorities), provider).build();
    let config = versions.with_client_cert_verifier(verifier.map_err(|e| rustls::Error::General(e.to_string()))?);
    Ok(Arc::new(config.with_single_cert(chain, key)?))
}

/// \[EXTENSION\] The configuration a replica connects to another with
/// (RULES.md D57). It trusts `authorities`, and presents `chain` and `key`,
/// so the other takes it as a member. It offers TLS 1.3 alone, whatever
/// `offer`'s least version, and `offer`'s groups (RULES.md D2755).
///
/// # Errors
///
/// rustls's, if the key does not fit the certificate or its kind is not
/// one aws-lc-rs signs with, or `offer` names no group.
pub fn presenting_config(
    authorities: RootCertStore,
    (chain, key): (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>),
    offer: &Offer,
) -> Result<Arc<ClientConfig>, rustls::Error> {
    let members = offer.for_members();
    let versions = ClientConfig::builder_with_provider(members.provider()?).with_protocol_versions(members.versions()?)?;
    Ok(Arc::new(versions.with_root_certificates(authorities).with_client_auth_cert(chain, key)?))
}

/// \[EXTENSION\] The certificate chain of the PEM file `chain` and the
/// private key of the PEM file `key`, a replica's identity (RULES.md D57).
///
/// # Errors
///
/// `InvalidData` if a file cannot be read, or holds no certificate or
/// key.
pub fn identity(chain: &str, key: &str) -> io::Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)> {
    let chain = certificates(chain)?;
    let private = PrivateKeyDer::from_pem_file(Path::new(key)).map_err(|e| invalid(key, e))?;
    Ok((chain, private))
}

/// \[EXTENSION\] The authorities of the PEM file `path`, which must be
/// named and hold one certificate at least.
///
/// # Errors
///
/// `InvalidData` if it is not named, cannot be read, or holds no
/// certificate.
pub fn roots(path: &str) -> io::Result<RootCertStore> {
    taken_roots(path).map(|(roots, _)| roots)
}

/// \[EXTENSION\] The authorities of the PEM file `path`, as `roots` takes
/// them, and what was taken (RULES.md D3525).
///
/// # Errors
///
/// As `roots`.
pub fn taken_roots(path: &str) -> io::Result<(RootCertStore, Authorities)> {
    authorities(path)?.ok_or_else(|| invalid("TLS", "no authorities are named"))
}

fn invalid(what: &str, e: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("{what}: {e}"))
}

/// The certificates of the PEM file `path`, one at least.
fn certificates(path: &str) -> io::Result<Vec<CertificateDer<'static>>> {
    let found = CertificateDer::pem_file_iter(Path::new(path)).map_err(|e| invalid(path, e))?;
    let found = found.collect::<Result<Vec<_>, _>>().map_err(|e| invalid(path, e))?;
    if found.is_empty() {
        return Err(invalid(path, "no certificate"));
    }
    Ok(found)
}

/// The authorities of the PEM file `path`, if it is named, and what was
/// taken. The file is read once, so its digest is of the octets the
/// authorities were made of (RULES.md D3525).
fn authorities(path: &str) -> io::Result<Option<(RootCertStore, Authorities)>> {
    if path.is_empty() {
        return Ok(None);
    }
    let octets = std::fs::read(path).map_err(|e| invalid(path, e))?;
    let found = CertificateDer::pem_slice_iter(&octets).collect::<Result<Vec<_>, _>>().map_err(|e| invalid(path, e))?;
    if found.is_empty() {
        return Err(invalid(path, "no certificate"));
    }
    let mut roots = RootCertStore::empty();
    for certificate in found {
        roots.add(certificate).map_err(|e| invalid(path, e))?;
    }
    let count = u64::try_from(roots.len()).unwrap_or(u64::MAX);
    let taken = Authorities { digest: hex(digest(&SHA256, &octets).as_ref()), count, taken: SystemClock.now() };
    Ok(Some((roots, taken)))
}

/// The configuration `files` make.
///
/// # Errors
///
/// `InvalidData` if the chain or key is not named, a file cannot be read,
/// holds no certificate or key, or the key does not fit the certificate.
fn load(files: &Files) -> io::Result<Arc<Offered>> {
    if files.chain.is_empty() || files.key.is_empty() {
        return Err(invalid("TLS", "SERVER.TLS_CERTIFICATE and SERVER.TLS_KEY name its files"));
    }
    let chain = certificates(&files.chain)?;
    let own = chain.first().cloned().ok_or_else(|| invalid(&files.chain, "no certificate"))?;
    let private = PrivateKeyDer::from_pem_file(Path::new(&files.key)).map_err(|e| invalid(&files.key, e))?;
    let (roots, taken) = authorities(&files.authorities)?.unzip();
    let config = server_config((chain, private), roots, &files.offer).map_err(|e| invalid(&files.chain, e))?;
    Ok(Offered::of(config, &own, taken))
}

/// `files`, shown among `db`'s files (RULES.md D56), each read once.
///
/// # Errors
///
/// `Other` if the database is closed.
fn noted(db: &Database, files: &Files) -> io::Result<Vec<Noted>> {
    let notes = files.named().into_iter().map(|f| db.note_file(Path::new(f), false)).collect::<turborel::error::Result<Vec<_>>>();
    let notes = notes.map_err(|e| io::Error::other(e.msg))?;
    notes.iter().for_each(Noted::read);
    Ok(notes)
}

impl Tls {
    /// TLS by `config`, which presents `certificate`, its chain's first, as
    /// `server_config` makes it of that chain. It is `required` if a client
    /// in the clear is refused. The certificate's channel binding is
    /// offered to SCRAM-SHA-256-PLUS.
    pub fn new(config: Arc<ServerConfig>, certificate: &CertificateDer<'_>, required: bool) -> Tls {
        Tls::offering(Offered::of(config, certificate, None), required)
    }

    /// TLS by `offered`.
    fn offering(offered: Arc<Offered>, required: bool) -> Tls {
        Tls { offered: RwLock::new(offered), required, notes: Mutex::new(Vec::new()), source: None }
    }

    /// TLS of `files`.
    ///
    /// # Errors
    ///
    /// `InvalidData` if the chain or key is not named, a file cannot be
    /// read, holds no certificate or key, or the key does not fit the
    /// certificate.
    pub fn from_files(files: &Files, required: bool) -> io::Result<Tls> {
        Ok(Tls::offering(load(files)?, required))
    }

    /// It, with its files as `db`'s settings name them, shown among `db`'s
    /// files. They are taken again when the settings change or `reload`
    /// asks.
    ///
    /// # Errors
    ///
    /// `Other` if the database is closed.
    pub fn of(self, db: &Database) -> io::Result<Tls> {
        let files = Files::of(db);
        let notes = noted(db, &files)?;
        Ok(Tls { notes: Mutex::new(notes), source: Some(Source { db: db.clone(), tried: Mutex::new(files) }), ..self })
    }

    /// Takes its files again, as its database's settings name them, for the
    /// connections after. It is told either way, and keeps those it had if
    /// it fails. It returns whether it took them, and false for a TLS not
    /// of a database's settings.
    pub fn reload(&self) -> bool {
        let Some(source) = &self.source else { return false };
        let files = Files::of(&source.db);
        whole(source.tried.lock()).clone_from(&files);
        match load(&files).and_then(|offered| Ok((offered, noted(&source.db, &files)?))) {
            Ok((offered, notes)) => {
                let ca_digest = offered.authorities.as_ref().map(|a| a.digest.clone()).unwrap_or_default();
                *whole(self.offered.write()) = offered;
                *whole(self.notes.lock()) = notes;
                source.db.tell(&Event::TlsReloaded { certificate: files.chain, ca_digest });
                true
            }
            Err(e) => {
                source.db.tell(&Event::TlsReloadFailed { message: e.to_string() });
                false
            }
        }
    }

    /// Takes its files again if the settings name others than it last
    /// tried to take.
    fn refresh(&self) {
        let Some(source) = &self.source else { return };
        let changed = Files::of(&source.db) != *whole(source.tried.lock());
        if changed {
            self.reload();
        }
    }

    /// Whether a client in the clear is refused.
    pub fn required(&self) -> bool {
        self.required
    }

    /// \[EXTENSION\] The client authorities it took last, of
    /// SERVER.TLS_CLIENT_CA, none if it asks clients for no certificate
    /// (RULES.md D3525).
    pub fn authorities(&self) -> Option<Authorities> {
        whole(self.offered.read()).authorities.clone()
    }

    /// `transport`, secured by TLS if its client begins a handshake, else as
    /// it is. The byte read to tell is read again.
    ///
    /// # Errors
    ///
    /// The connection's, if it ends before a byte, or the handshake fails,
    /// with the stream given back, rustls's alert sent on it.
    pub async fn secure(&self, mut transport: Box<dyn Transport>) -> Result<Secured, Unsecured> {
        let first = match transport.read_u8().await {
            Ok(first) => first,
            Err(why) => return Err(Unsecured { why, transport }),
        };
        let prefixed = Prefixed { first: Some(first), inner: transport };
        if first != HANDSHAKE {
            return Ok(Secured::Plain(Box::new(prefixed)));
        }
        self.refresh();
        // The configuration and its binding are taken at once, so a reload
        // after leaves this connection both of the certificate it was
        // presented.
        let offered = Arc::clone(&*whole(self.offered.read()));
        let acceptor = TlsAcceptor::from(Arc::clone(&offered.config));
        let secured =
            acceptor.accept(prefixed).into_fallible().await.map_err(|(why, back)| Unsecured { why, transport: Box::new(back) })?;
        let connection = secured.get_ref().1;
        let presented = connection.peer_certificates().and_then(<[_]>::first);
        let certificate = presented.and_then(|c| common_name(c));
        let issued = presented.and_then(|c| not_before(c)).map(|t| t.unix_seconds());
        let told = Handshaken { certificate, issued, end_point: offered.end_point.clone(), exporter: exporter(connection) };
        Ok(Secured::Tls(Box::new(direct::Encrypted(secured)), told))
    }
}

/// A stream with a byte read from it put back before it.
struct Prefixed {
    first: Option<u8>,
    inner: Box<dyn Transport>,
}

impl Transport for Prefixed {
    fn direct(&mut self) -> Option<&mut dyn Direct> {
        // The byte put back is read first, through the runtime.
        if self.first.is_some() {
            return None;
        }
        self.inner.direct()
    }

    fn watch(&self) -> Option<crate::transport::Watch> {
        self.inner.watch()
    }

    fn half_closes(&self) -> bool {
        self.inner.half_closes()
    }
}

/// The byte put back is read first, then the stream's own.
impl AsyncRead for Prefixed {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        if buf.remaining() > 0
            && let Some(first) = self.first.take()
        {
            buf.put_slice(&[first]);
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for Prefixed {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    // A TLS session's records go to the socket in one write, not one
    // each (`Holding` passes it on likewise).
    fn poll_write_vectored(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bufs: &[io::IoSlice<'_>]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}
