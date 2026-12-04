//! \[DESIGN\] TLS by mode (RULES.md D204), with the feature `tls`. This is
//! the client's TLS for each `TlsMode`. `prefer` and `require` encrypt and
//! check that the server holds the key of the certificate it presents,
//! but not who signed it, so they keep out an eavesdropper and not a
//! server in the middle. `verify-ca` checks the certificate against the
//! authorities trusted, not its name. `verify-full` checks both, as
//! `tls::trusting` does. Each presents the client's certificate if one is
//! given, held in memory or named by files (`identity.rs`).

use std::sync::Arc;

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::sign::{CertifiedKey, SingleCertAndKey};
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, SignatureScheme};

use crate::connection::{Result, failed};
use crate::settings::{TlsFiles, TlsMode};

use super::identity::certified;
use super::{offer, roots, unreadable};

/// The cryptography the client's TLS is made of, aws-lc-rs's (RULES.md
/// D26).
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// \[DESIGN\] The verifier of `prefer` and `require`. It takes any
/// certificate, the handshake's signatures checked against its key.
#[derive(Debug)]
struct Unchecked(Arc<CryptoProvider>);

impl ServerCertVerifier for Unchecked {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// \[DESIGN\] The verifier of `verify-ca`. The certificate is checked as
/// `verify-full` checks it, but a name it is not of is taken.
#[derive(Debug)]
struct AnyName(Arc<WebPkiServerVerifier>);

/// Whether `e` is a certificate's refusal for the name alone.
fn of_another_name(e: &rustls::Error) -> bool {
    matches!(e, rustls::Error::InvalidCertificate(CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. }))
}

impl ServerCertVerifier for AnyName {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        let checked = self.0.verify_server_cert(end_entity, intermediates, server_name, ocsp, now);
        checked.or_else(|e| if of_another_name(&e) { Ok(ServerCertVerified::assertion()) } else { Err(e) })
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        self.0.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        self.0.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_verify_schemes()
    }
}

/// The verifier of the authorities `files` trust, for `mode`, which
/// verifies. None trusted is refused, saying how to trust one or to
/// choose a weaker mode knowingly, as `verify-full` is the default and a
/// first connection meets this (RULES.md D3213).
fn trusted(files: &TlsFiles, mode: TlsMode) -> Result<Arc<WebPkiServerVerifier>> {
    if files.roots.is_none() && !files.system_roots {
        return Err(failed(&format!(
            "[DESIGN] no certificate authority is trusted, and tls_mode {} verifies the server's certificate: name the PEM file of \
             the authority that signed it by tls_roots (the turborel command's --tls FILE), or trust the platform's by \
             tls_system_roots (--tls-system-roots), or choose a weaker tls_mode knowingly (--tls-mode), as require, which encrypts \
             without verifying, or disable, which is plain TCP",
            mode.word()
        )));
    }
    let store = roots(files.roots.as_deref(), files.system_roots)?;
    let built = WebPkiServerVerifier::builder_with_provider(Arc::new(store), provider()).build();
    built.map_err(|e| failed(&format!("[DESIGN] cannot make TLS: {e}")))
}

/// The chain and signing key `files` present, none if they present no
/// certificate. Credentials held in memory come before the files
/// (RULES.md D2560), and are refused if expired (D2561).
fn identity(files: &TlsFiles) -> Result<Option<CertifiedKey>> {
    if let Some(held) = files.held_at(std::time::SystemTime::now())? {
        return Ok(Some(held));
    }
    let Some(chain) = files.certificate.as_deref() else { return Ok(None) };
    let key = files.key.as_deref().ok_or_else(|| failed("[DESIGN] a client certificate is presented with its key, and none is named"))?;
    let certificates = CertificateDer::pem_file_iter(chain).map_err(unreadable(chain))?;
    let certificates = certificates.collect::<std::result::Result<Vec<_>, _>>().map_err(unreadable(chain))?;
    let private = PrivateKeyDer::from_pem_file(key).map_err(unreadable(key))?;
    let presented = certified(certificates, private).map_err(|e| failed(&format!("[DESIGN] cannot present the certificate: {e}")))?;
    Ok(Some(presented))
}

/// The client's TLS of `mode`, trusting and presenting what `files` name,
/// and offering what they say (RULES.md D2758). `TlsMode::Disable` has
/// none.
///
/// # Errors
///
/// A connection failure if a file cannot be read, `verify-ca` or
/// `verify-full` is asked for with no authority trusted, saying how to
/// trust one or to choose a weaker mode, or rustls
/// cannot make it, as of no group offered. SQLSTATE 08001 if the
/// certificate held in memory has expired. SQLCODE -910 if the credentials' lock is poisoned.
pub fn config(mode: TlsMode, files: &TlsFiles) -> Result<Option<Arc<ClientConfig>>> {
    let verifier: Arc<dyn ServerCertVerifier> = match mode {
        TlsMode::Disable => return Ok(None),
        TlsMode::Prefer | TlsMode::Require => Arc::new(Unchecked(provider())),
        TlsMode::VerifyCa => Arc::new(AnyName(trusted(files, mode)?)),
        TlsMode::VerifyFull => trusted(files, mode)?,
    };
    let wants = offer::builder(&files.offer)?.dangerous().with_custom_certificate_verifier(verifier);
    let config = match identity(files)? {
        Some(presented) => wants.with_client_cert_resolver(Arc::new(SingleCertAndKey::from(presented))),
        None => wants.with_no_client_auth(),
    };
    Ok(Some(Arc::new(config)))
}
