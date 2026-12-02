//! \[EXTENSION\] A client's certificate and private key held in memory
//! (RULES.md D2560), what its certificate says (D2561), and credentials a
//! pool's next connections present when replaced (D2562). With the feature
//! `tls`.
//!
//! An `Identity` is loaded the moment it is made. The chain and key it is
//! given are the caller's, borrowed and never kept. The key is loaded by
//! rustls into a signing key of aws-lc-rs, checked to be the key of the
//! certificate, and the bytes rustls loaded it from are wiped as it does.
//! So the identity holds the signing key alone, which aws-lc wipes as it is
//! freed, and no byte of the key as given. It is never shown, by `Debug`
//! or in a failure.
//!
//! `Credentials` holds an identity its clones share, which `replace` swaps.
//! A connection's TLS is made from the identity there as the connection
//! is made, so the connections after a replacement present the new one,
//! and those made go on with the one they presented.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::sign::CertifiedKey;
use rustls::{Error, InconsistentKeys};
use turborel::error::{Code, SqlError};
use turborel_protocol::Failure;
use turborel_protocol::der::{Described, describe};

use crate::connection::Result;
use crate::settings::{TlsFiles, invalid};

/// \[EXTENSION\] A client's certificate chain, its own certificate first,
/// and its private key, loaded from memory. Its clones share it.
#[derive(Clone)]
pub struct Identity {
    held: Arc<Held>,
}

/// What an identity holds, the chain with its signing key, and what its
/// certificate says.
struct Held {
    certified: CertifiedKey,
    described: Described,
}

impl std::fmt::Debug for Identity {
    /// Its subject and validity, never its key.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let d = &self.held.described;
        f.debug_struct("Identity")
            .field("subject", &d.subject)
            .field("not_before", &d.not_before.to_string())
            .field("not_after", &d.not_after.to_string())
            .finish_non_exhaustive()
    }
}

/// The same identity, made once and shared.
impl PartialEq for Identity {
    fn eq(&self, other: &Identity) -> bool {
        Arc::ptr_eq(&self.held, &other.held)
    }
}

impl Eq for Identity {}

impl Identity {
    /// The identity of the certificate chain `chain` and private key `key`,
    /// each PEM. The chain is one certificate or more, the client's own
    /// first. The key is PKCS #8, PKCS #1 or SEC1. Neither is kept, so the
    /// caller may wipe them once it returns. rustls's PEM reader leaves a
    /// working copy of the key's base64 unwiped, so a caller that wants no
    /// copy left gives DER (`from_der`).
    ///
    /// # Errors
    ///
    /// SQLSTATE 08001 if the chain holds no certificate, the key cannot be
    /// read, the certificate is not of X.509, or the key is not its key.
    pub fn from_pem(chain: &[u8], key: &[u8]) -> Result<Identity> {
        let certificates = CertificateDer::pem_slice_iter(chain).collect::<std::result::Result<Vec<_>, _>>();
        // What PEM cannot be read for may quote it, and a key may sit
        // beside the chain, so it is not said.
        let certificates = certificates.map_err(|_| invalid("[EXTENSION] the certificate chain held in memory cannot be read as PEM"))?;
        let private = PrivateKeyDer::from_pem_slice(key).map_err(|_| invalid(UNREAD_KEY))?;
        Identity::loaded(certificates, private)
    }

    /// The identity of the certificates `chain`, each DER, the client's own
    /// first, and the private key `key`, DER of PKCS #8, PKCS #1 or SEC1.
    /// Neither is kept, so the caller may wipe them once it returns.
    ///
    /// # Errors
    ///
    /// As `from_pem`'s.
    pub fn from_der(chain: &[&[u8]], key: &[u8]) -> Result<Identity> {
        let certificates = chain.iter().map(|c| CertificateDer::from(c.to_vec())).collect();
        let private = PrivateKeyDer::try_from(key).map_err(|_| invalid(UNREAD_KEY))?;
        Identity::loaded(certificates, private.clone_key())
    }

    /// The identity of `chain` and `key`, the key loaded and checked
    /// against the chain's first certificate. rustls wipes `key` as it
    /// loads it.
    fn loaded(chain: Vec<CertificateDer<'static>>, key: PrivateKeyDer<'static>) -> Result<Identity> {
        let first = chain.first().ok_or_else(|| invalid("[EXTENSION] the certificate chain held in memory holds no certificate"))?;
        let described =
            describe(first).ok_or_else(|| invalid("[EXTENSION] the certificate held in memory cannot be read as an X.509 certificate"))?;
        let certified = certified(chain, key).map_err(|e| {
            if matches!(e, Error::InconsistentKeys(InconsistentKeys::KeyMismatch)) {
                invalid(&format!("[EXTENSION] the private key held in memory is not the key of the certificate of {}", described.subject))
            } else {
                invalid(&format!("[EXTENSION] cannot present the certificate of {}: {e}", described.subject))
            }
        })?;
        Ok(Identity { held: Arc::new(Held { certified, described }) })
    }

    /// What the identity's certificate, the chain's first, says of whom it
    /// names and when it holds (RULES.md D2561).
    pub fn certificate(&self) -> &Described {
        &self.held.described
    }

    /// The chain and signing key a connection's TLS presents.
    pub(crate) fn certified(&self) -> CertifiedKey {
        self.held.certified.clone()
    }
}

/// The failure of a key that cannot be read.
const UNREAD_KEY: &str = "[EXTENSION] the private key held in memory cannot be read as PEM or DER of PKCS #8, PKCS #1 or SEC1";

/// The chain `chain` with the signing key `key` loads to, checked to be
/// the key of its first certificate, as rustls checks a chain and key from
/// files. The bytes of `key` are wiped as rustls loads them.
pub(crate) fn certified(chain: Vec<CertificateDer<'static>>, key: PrivateKeyDer<'static>) -> std::result::Result<CertifiedKey, Error> {
    CertifiedKey::from_der(chain, key, &rustls::crypto::aws_lc_rs::default_provider())
}

/// \[EXTENSION\] The identity a client presents, shared by its clones, and
/// replaced for the connections made after (RULES.md D2562). Settings and
/// a pool over them hold one, so the pool's next connections present the
/// identity last put.
#[derive(Clone)]
pub struct Credentials {
    held: Arc<Mutex<Identity>>,
}

impl std::fmt::Debug for Credentials {
    /// The identity it holds, as its `Debug` shows it, never its key.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.current() {
            Ok(identity) => f.debug_tuple("Credentials").field(&identity).finish(),
            Err(_) => f.write_str("Credentials(poisoned)"),
        }
    }
}

/// The same credentials, shared by clones.
impl PartialEq for Credentials {
    fn eq(&self, other: &Credentials) -> bool {
        Arc::ptr_eq(&self.held, &other.held)
    }
}

impl Eq for Credentials {}

/// A failure of the credentials' lock poisoned (SQLCODE -910, R-ERR-4).
fn poisoned() -> Failure {
    Failure::from(&SqlError::new(Code::Api, "[DESIGN] the credentials' lock is poisoned: a thread panicked holding it"))
}

impl Credentials {
    /// Credentials of `identity`.
    pub fn new(identity: Identity) -> Credentials {
        Credentials { held: Arc::new(Mutex::new(identity)) }
    }

    /// The identity they hold now.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if their lock is poisoned.
    pub fn current(&self) -> Result<Identity> {
        Ok(self.held.lock().map_err(|_| poisoned())?.clone())
    }

    /// Puts `identity` in place of the one they hold, for every connection
    /// made by them, or by a clone of them, from now on. Connections made
    /// go on with the identity they presented.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if their lock is poisoned.
    pub fn replace(&self, identity: Identity) -> Result<()> {
        *self.held.lock().map_err(|_| poisoned())? = identity;
        Ok(())
    }
}

/// \[EXTENSION\] Refuses the certificate `described` if it expired before
/// `now`, before any connection is made (RULES.md D2561).
///
/// # Errors
///
/// SQLSTATE 08001, saying whose certificate and when it expired.
pub fn unexpired(described: &Described, now: SystemTime) -> Result<()> {
    if described.not_after.system_time().is_some_and(|end| end < now) {
        let msg = format!("[EXTENSION] the client certificate of {} expired at {}", described.subject, described.not_after);
        return Err(invalid(&msg));
    }
    Ok(())
}

/// What the first certificate of the PEM file `path` says, if it can be
/// read.
fn described_file(path: &Path) -> Option<Described> {
    let first = CertificateDer::pem_file_iter(path).ok()?.next()?.ok()?;
    describe(&first)
}

impl TlsFiles {
    /// \[EXTENSION\] What the certificate the client presents says of whom
    /// it names and when it holds (RULES.md D2561). It is the credentials'
    /// if there are any, else the first of the certificate file's, else
    /// none.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the credentials' lock is poisoned. SQLSTATE 08001
    /// if the certificate file cannot be read or its first certificate is
    /// not of X.509.
    pub fn presented(&self) -> Result<Option<Described>> {
        if let Some(credentials) = &self.credentials {
            return Ok(Some(credentials.current()?.certificate().clone()));
        }
        let Some(path) = self.certificate.as_deref() else { return Ok(None) };
        let described = described_file(path);
        described.map(Some).ok_or_else(|| invalid(&format!("[EXTENSION] cannot read a certificate of {}", path.display())))
    }

    /// The chain and signing key a connection's TLS presents from the
    /// credentials, if any, which come before the files. One expired before
    /// `now` is refused, before any connection is made (RULES.md D2561).
    pub(crate) fn held_at(&self, now: SystemTime) -> Result<Option<CertifiedKey>> {
        let Some(credentials) = &self.credentials else { return Ok(None) };
        let identity = credentials.current()?;
        unexpired(identity.certificate(), now)?;
        Ok(Some(identity.certified()))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use turborel_protocol::der::{GENERALIZED_TIME, time};

    use super::*;

    /// What a certificate valid through `not_after`, a GeneralizedTime,
    /// says.
    fn through(not_after: &str) -> Described {
        let at = |text: &str| time(&[&[GENERALIZED_TIME, 15][..], text.as_bytes()].concat()).unwrap().0;
        Described { subject: "CN=ann".into(), common_name: Some("ann".into()), not_before: at("20000101000000Z"), not_after: at(not_after) }
    }

    /// Verifies: [EXTENSION] RULES.md D2561, RFC 5280 §4.1.2.5. A
    /// certificate is valid through its notAfter, inclusive, so it is taken
    /// at that second and refused a second after, saying whose and when.
    /// One valid past what the platform's time can hold is taken.
    #[test]
    fn a_certificate_expires_after_its_last_second() {
        let described = through("20300101000000Z");
        let end = described.not_after.system_time().unwrap();
        assert!(unexpired(&described, end).is_ok());
        assert!(unexpired(&described, end.checked_sub(Duration::from_secs(86_400)).unwrap()).is_ok());
        let refused = unexpired(&described, end.checked_add(Duration::from_secs(1)).unwrap()).unwrap_err();
        assert_eq!(refused.sqlstate, "08001");
        assert_eq!(refused.message, "the client certificate of CN=ann expired at 2030-01-01 00:00:00 UTC");
        assert!(unexpired(&through("99991231235959Z"), end).is_ok());
    }
}
