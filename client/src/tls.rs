//! \[DESIGN\] TLS for a client (RULES.md D26, D42), with the feature `tls`.
//! It is rustls, its cryptography from aws-lc-rs. The client trusts the
//! certificates it is given, and the platform's certificate authorities
//! only when asked, with the feature `system-roots` (`roots`). It checks
//! the server's certificate against the name it connects to, or as its
//! `TlsMode` says (`modes`, RULES.md D204). The handshake is done before
//! Hello, so a server it does not trust is a connection failure (SQLSTATE
//! 08006) that says why. A client's certificate and key may be files or
//! held in memory (`identity`, RULES.md D2560). It takes TLS 1.3 alone
//! unless told to take TLS 1.2 too, and offers rustls's key exchange
//! groups unless given others (`offer.rs`, RULES.md D2758). A server's
//! certificate may be signed by ML-DSA, which it verifies over TLS 1.3
//! (RULES.md D2759).

pub mod identity;
pub mod modes;
mod offer;

/// What a certificate says of whom it names and when it holds, and its
/// times (RULES.md D2561).
pub use turborel_protocol::der::{Described, Time};

use std::io::ErrorKind;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::Arc;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{ClientConfig, ClientConnection, ProtocolVersion, RootCertStore, StreamOwned};
use turborel_protocol::scram::{EXPORTER_BYTES, EXPORTER_LABEL};

use crate::Failure;
use crate::connection::{Connection, Mechanism, Result, TlsChannel, failed};
use crate::settings::TlsOffer;
use crate::target::Target;
use crate::timeouts::{Bound, Patient, Timeouts, limit, tcp_to};

/// A connection's stream, secured.
pub type TlsStream = StreamOwned<ClientConnection, TcpStream>;

/// Bounded as the TCP connection it secures is.
impl Bound for TlsStream {
    fn bound(&self, within: Option<std::time::Duration>) -> std::io::Result<()> {
        self.get_ref().bound(within)
    }
    fn gone(&self) -> bool {
        self.get_ref().gone()
    }
}

/// A client's TLS that trusts the certificates in the PEM file `roots`,
/// and only them.
///
/// # Errors
///
/// A connection failure if the file cannot be read or holds no
/// certificate it can trust.
pub fn trusting(roots: &Path) -> Result<Arc<ClientConfig>> {
    config(authorities(roots)?)
}

/// A client's TLS that trusts the certificates in the PEM file `roots`,
/// and presents to the server the certificate chain in the PEM file
/// `chain`, its own first, its private key in the PEM file `key`. It is
/// for the server's mechanism `certificate` (`connection::Certificate`).
///
/// # Errors
///
/// A connection failure if a file cannot be read, holds no certificate or
/// key, or the key does not fit the certificate.
pub fn presenting(roots: &Path, identity: (&Path, &Path)) -> Result<Arc<ClientConfig>> {
    presenting_to(authorities(roots)?, identity)
}

/// A client's TLS that trusts the certificates of `store`, and presents
/// to the server the certificate chain in the PEM file `chain`, its own
/// first, its private key in the PEM file `key`, as `presenting` does.
///
/// # Errors
///
/// As `presenting`'s.
pub fn presenting_to(store: RootCertStore, (chain, key): (&Path, &Path)) -> Result<Arc<ClientConfig>> {
    presenting_offering(store, (chain, key), &TlsOffer::default())
}

/// A client's TLS that trusts the certificates of `store`, presents those
/// of the PEM files `chain` and `key`, as `presenting_to` does, and offers
/// what `offer` says (RULES.md D2758).
///
/// # Errors
///
/// As `presenting`'s, and if `offer` names no group.
pub fn presenting_offering(store: RootCertStore, (chain, key): (&Path, &Path), offer: &TlsOffer) -> Result<Arc<ClientConfig>> {
    let certificates = CertificateDer::pem_file_iter(chain).map_err(unreadable(chain))?;
    let certificates = certificates.collect::<std::result::Result<Vec<_>, _>>().map_err(unreadable(chain))?;
    let private = PrivateKeyDer::from_pem_file(key).map_err(unreadable(key))?;
    let presented = offer::builder(offer)?.with_root_certificates(store).with_client_auth_cert(certificates, private);
    Ok(Arc::new(presented.map_err(|e| failed(&format!("[DESIGN] cannot present {}: {e}", chain.display())))?))
}

/// A client's TLS that trusts the certificates of `store`, and presents
/// to the server the certificate chain and key `identity` holds in memory
/// (RULES.md D2560), as `presenting_to` presents those of files.
///
/// # Errors
///
/// A connection failure if rustls cannot make it.
pub fn presenting_identity(store: RootCertStore, identity: &identity::Identity) -> Result<Arc<ClientConfig>> {
    let presented = offer::builder(&TlsOffer::default())?.with_root_certificates(store);
    Ok(Arc::new(presented.with_client_cert_resolver(Arc::new(rustls::sign::SingleCertAndKey::from(identity.certified())))))
}

/// The failure of the PEM file `path` that cannot be read.
fn unreadable(path: &Path) -> impl Fn(rustls::pki_types::pem::Error) -> Failure + '_ {
    move |e| failed(&format!("[DESIGN] cannot read {}: {e}", path.display()))
}

/// The certificates of the PEM file `roots`, to trust, one at least.
fn authorities(roots: &Path) -> Result<RootCertStore> {
    let mut store = RootCertStore::empty();
    for certificate in CertificateDer::pem_file_iter(roots).map_err(unreadable(roots))? {
        store
            .add(certificate.map_err(unreadable(roots))?)
            .map_err(|e| failed(&format!("[DESIGN] cannot trust {}: {e}", roots.display())))?;
    }
    if store.is_empty() {
        return Err(failed(&format!("[DESIGN] {} holds no certificate", roots.display())));
    }
    Ok(store)
}

/// The certificate authorities a client trusts. They are those of the PEM
/// file `file`, if one is named, and the platform's if `platform` says so,
/// at least one.
///
/// The platform's are its store's (rustls-native-certs). That is the
/// keychain's on macOS, the system store's on Windows, and the system's
/// bundle elsewhere. Or it is instead those of the files the environment's
/// SSL_CERT_FILE and SSL_CERT_DIR name, if either is set. Those of its
/// certificates rustls cannot parse are left out, and none it can parse is
/// a failure. Taking them trusts every authority the platform does, many
/// more than a server's own usually needs, so they are taken only when asked.
///
/// # Errors
///
/// A connection failure if `file` cannot be read or holds no certificate
/// it can trust. Also if the platform's are asked for and none can be
/// read, or the client was built without the feature `system-roots`. Also
/// if neither is asked for.
pub fn roots(file: Option<&Path>, platform: bool) -> Result<RootCertStore> {
    let mut store = match file {
        Some(path) => authorities(path)?,
        None => RootCertStore::empty(),
    };
    if platform {
        platform_authorities(&mut store)?;
    }
    if store.is_empty() {
        return Err(failed("[DESIGN] no certificate authority is trusted: name a file of them, or the platform's"));
    }
    Ok(store)
}

/// `store`, the platform's certificate authorities added, one at least.
#[cfg(feature = "system-roots")]
fn platform_authorities(store: &mut RootCertStore) -> Result<()> {
    let loaded = rustls_native_certs::load_native_certs();
    let (added, _) = store.add_parsable_certificates(loaded.certs);
    if added == 0 {
        let errors: Vec<String> = loaded.errors.iter().map(ToString::to_string).collect();
        let why = if errors.is_empty() { "it holds none".to_owned() } else { errors.join("; ") };
        return Err(failed(&format!("[DESIGN] cannot trust the platform's certificate authorities: {why}")));
    }
    Ok(())
}

/// Refused, as the client was built without the feature `system-roots`.
#[cfg(not(feature = "system-roots"))]
fn platform_authorities(_: &mut RootCertStore) -> Result<()> {
    Err(failed("[DESIGN] the platform's certificate authorities are trusted only with the feature `system-roots`"))
}

/// A client's TLS that trusts the certificates of `store`, offering TLS
/// 1.3 alone and rustls's groups.
///
/// # Errors
///
/// A connection failure if rustls cannot make it.
pub fn config(store: RootCertStore) -> Result<Arc<ClientConfig>> {
    offering(store, &TlsOffer::default())
}

/// A client's TLS that trusts the certificates of `store`, offering what
/// `offer` says (RULES.md D2758).
///
/// # Errors
///
/// A connection failure if `offer` names no group, or rustls cannot make
/// it.
pub fn offering(store: RootCertStore, offer: &TlsOffer) -> Result<Arc<ClientConfig>> {
    Ok(Arc::new(offer::builder(offer)?.with_root_certificates(store).with_no_client_auth()))
}

/// Connects over TLS, by `config`, to the server named `name` at
/// `address`, as `user`, authenticated by `mechanism`. It waits as
/// `Timeouts::default` says, its handshake as a step of its login.
///
/// # Errors
///
/// As `Connection::open`. A connection failure if none can be made, in
/// time, or the handshake fails because the server's certificate is not
/// trusted, or not of `name`.
pub fn connect(
    address: impl ToSocketAddrs,
    (name, config): (&str, &Arc<ClientConfig>),
    user: &str,
    mechanism: &mut dyn Mechanism,
) -> Result<Connection<TlsStream>> {
    let timeouts = Timeouts::default();
    let tcp = tcp_to(address, timeouts.connect)?;
    // Where it reached, for a connection made again to cancel (`Target`).
    let server = tcp.peer_addr().map_err(|e| failed(&format!("[DESIGN] cannot set the connection up: {e}")))?;
    limit(&tcp, timeouts.connect)?;
    let stream = secured(tcp, (name, config))?;
    mechanism.bind(&channel(&stream));
    let reach = Target::Tls(server, name.to_owned(), Arc::clone(config));
    Ok(Connection::open_within(stream, (user, mechanism), timeouts)?.reached_by(reach))
}

/// What the handshake of `stream` gives a mechanism to bind its channel
/// to (`Mechanism::bind`). That is the certificate the server presented,
/// its chain's first, as DER. Over TLS 1.3 it is also the channel binding
/// `tls-exporter`, the keying material of the label RFC 9266 §2 gives, a
/// zero-length context and 32 bytes. Over TLS 1.2 there is none, because RFC 9266
/// §2 defines it there only with the extended master secret, which rustls
/// does not report.
pub fn channel(stream: &TlsStream) -> TlsChannel {
    let certificate = stream.conn.peer_certificates().and_then(<[_]>::first).map(|c| c.as_ref().to_vec());
    let exporter = (stream.conn.protocol_version() == Some(ProtocolVersion::TLSv1_3))
        .then(|| stream.conn.export_keying_material(vec![0_u8; EXPORTER_BYTES], EXPORTER_LABEL, Some(&[])).ok())
        .flatten();
    TlsChannel { certificate, exporter }
}

/// The connection `tcp` to the server of the name `name`, secured by TLS
/// as `config` says, its handshake done.
///
/// # Errors
///
/// As `connect`'s.
pub(crate) fn secured(tcp: TcpStream, (name, config): (&str, &Arc<ClientConfig>)) -> Result<TlsStream> {
    let server = ServerName::try_from(name.to_owned()).map_err(|e| failed(&format!("[DESIGN] {name} is no server's name: {e}")))?;
    let mut session = ClientConnection::new(Arc::clone(config), server).map_err(|e| failed(&format!("[DESIGN] cannot begin TLS: {e}")))?;
    tcp.set_nodelay(true).map_err(|e| failed(&format!("[DESIGN] cannot set the connection up: {e}")))?;
    // Each wait a signal interrupts is made again with the time left of
    // the limit the connection's maker set (RULES.md D1471).
    let within = tcp.read_timeout().map_err(|e| failed(&format!("[DESIGN] cannot set the connection up: {e}")))?;
    let mut patient = Patient::bounded(tcp, limit::<TcpStream>, within)?;
    while session.is_handshaking() {
        session.complete_io(&mut patient).map_err(|e| failed(&format!("[DESIGN] the TLS handshake failed: {e}{}", advice(&e))))?;
    }
    Ok(StreamOwned::new(session, patient.into_inner()))
}

/// \[DESIGN\] What a client whose handshake failed by `e` may do, named as
/// the settings and the command's options name it, so the first
/// connection a default of `verify-full` refuses says how to go on
/// (RULES.md D3213). A certificate refused is trusted by naming its
/// authority, or a weaker mode chosen knowingly. A server that answers
/// the handshake with no TLS, or ends it unanswered, as a server offering
/// none does, is reached over plain TCP only by a mode chosen knowingly.
/// Another failure, as of no group in common, has no advice.
fn advice(e: &std::io::Error) -> &'static str {
    let refused = e.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>());
    if matches!(refused, Some(rustls::Error::InvalidCertificate(_))) {
        return "; the server's certificate does not verify: trust the authority that signed it by tls_roots (the turborel \
                command's --tls FILE), or choose a weaker tls_mode knowingly (--tls-mode), as require, which encrypts without \
                verifying";
    }
    let unanswered = matches!(e.kind(), ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted);
    if unanswered || matches!(refused, Some(rustls::Error::InvalidMessage(_))) {
        return "; the server offers no TLS here: offer it by the server's SERVER.TLS, or connect over plain TCP knowingly, by \
                tls_mode disable or prefer (the turborel command's --tls-mode)";
    }
    ""
}
