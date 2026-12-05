//! Certificates for a server's TLS, made for each test run so none expires
//! in the repository. It also makes certificates its clients present, and
//! a database's settings that secure its server with them. With the
//! feature `tls`.

use std::path::PathBuf;

use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair, SanType};
use turborel::db::Database;
use turborel::value::Value;
use turborel_server::settings::{self, TLS, TLS_CERTIFICATE, TLS_KEY};

use crate::Scratch;

/// A certificate authority's certificate, and a server's chain and key
/// for "localhost" it issued, as PEM files.
pub struct Pki {
    /// Where the files are.
    pub scratch: Scratch,
    /// The authority's certificate.
    pub authority: PathBuf,
    /// The server's certificate chain.
    pub chain: PathBuf,
    /// The server's private key.
    pub key: PathBuf,
    /// The authority, to issue more.
    issuer: CertifiedIssuer<'static, KeyPair>,
}

/// The certificates of `Pki`, for the test `test`, each key ECDSA's of
/// P-256.
pub fn pki(test: &str) -> Pki {
    pki_of(test, &rcgen::PKCS_ECDSA_P256_SHA256)
}

/// The certificates of `Pki`, for the test `test`, each key ML-DSA-87's,
/// as CNSA 2.0 asks, the authority's and the server's (RULES.md D2759).
pub fn ml_dsa_pki(test: &str) -> Pki {
    pki_of(test, &rcgen::PKCS_ML_DSA_87)
}

/// The certificates of `Pki`, for the test `test`, each key of `algorithm`.
fn pki_of(test: &str, algorithm: &'static rcgen::SignatureAlgorithm) -> Pki {
    let scratch = Scratch::new(test);
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let issuer = CertifiedIssuer::self_signed(params, KeyPair::generate_for(algorithm).unwrap()).unwrap();
    let key = KeyPair::generate_for(algorithm).unwrap();
    let certificate = CertificateParams::new(vec!["localhost".to_owned()]).unwrap().signed_by(&key, &issuer).unwrap();
    let (authority, chain, key_file) = (scratch.path("ca.pem"), scratch.path("chain.pem"), scratch.path("key.pem"));
    std::fs::write(&authority, issuer.pem()).unwrap();
    std::fs::write(&chain, certificate.pem()).unwrap();
    std::fs::write(&key_file, key.serialize_pem()).unwrap();
    Pki { scratch, authority, chain, key: key_file, issuer }
}

/// A client's certificate chain and private key, as PEM files.
pub struct Identity {
    /// The certificate chain.
    pub chain: PathBuf,
    /// The private key.
    pub key: PathBuf,
}

/// A certificate `pki`'s authority issued a client, its subject's common
/// name `name`, beside `pki`'s files.
pub fn client_certificate(pki: &Pki, name: &str) -> Identity {
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.distinguished_name.push(DnType::CommonName, name);
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    signed(pki, name, &params)
}

/// A client's certificate and private key held in memory, each as PEM
/// and as DER. Nothing of them is written to a file.
pub struct Held {
    /// The certificate, as PEM.
    pub chain_pem: String,
    /// The private key, PKCS #8, as PEM.
    pub key_pem: String,
    /// The certificate, as DER.
    pub chain_der: Vec<u8>,
    /// The private key, PKCS #8, as DER.
    pub key_der: Vec<u8>,
}

/// A day, as its year, month and day.
pub type Day = (i32, u8, u8);

/// A certificate `pki`'s authority issued a client, its subject's common
/// name `name`, held in memory. It is valid from the first day of
/// `validity` through the second, if given, else for rcgen's default span.
pub fn client_in_memory(pki: &Pki, name: &str, validity: Option<(Day, Day)>) -> Held {
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.distinguished_name.push(DnType::CommonName, name);
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    if let Some(((y1, m1, d1), (y2, m2, d2))) = validity {
        params.not_before = rcgen::date_time_ymd(y1, m1, d1);
        params.not_after = rcgen::date_time_ymd(y2, m2, d2);
    }
    let key = KeyPair::generate().unwrap();
    let certificate = params.signed_by(&key, &pki.issuer).unwrap();
    Held { chain_pem: certificate.pem(), key_pem: key.serialize_pem(), chain_der: certificate.der().to_vec(), key_der: key.serialize_der() }
}

/// A certificate of `params` `pki`'s authority issued, its chain and key
/// beside `pki`'s files as `name`.pem and `name`.key.
fn signed(pki: &Pki, name: &str, params: &CertificateParams) -> Identity {
    let key = KeyPair::generate().unwrap();
    let certificate = params.signed_by(&key, &pki.issuer).unwrap();
    let identity = Identity { chain: pki.scratch.path(&format!("{name}.pem")), key: pki.scratch.path(&format!("{name}.key")) };
    std::fs::write(&identity.chain, certificate.pem()).unwrap();
    std::fs::write(&identity.key, key.serialize_pem()).unwrap();
    identity
}

/// The extended key usages a certificate `issued` makes lists [RFC 5280
/// §4.2.1.12].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Usages {
    /// serverAuth alone, as a public authority issues a server's.
    Server,
    /// clientAuth alone.
    Client,
    /// serverAuth and clientAuth, as a member of a replica group needs,
    /// which both connects to the others and is connected to.
    Both,
}

/// A certificate for "localhost" `pki`'s authority issued, listing
/// `usages`, its chain and key beside `pki`'s files as `name`.pem and
/// `name`.key.
pub fn issued(pki: &Pki, name: &str, usages: Usages) -> Identity {
    let mut params = CertificateParams::new(vec!["localhost".to_owned()]).unwrap();
    params.extended_key_usages = match usages {
        Usages::Server => vec![ExtendedKeyUsagePurpose::ServerAuth],
        Usages::Client => vec![ExtendedKeyUsagePurpose::ClientAuth],
        Usages::Both => vec![ExtendedKeyUsagePurpose::ServerAuth, ExtendedKeyUsagePurpose::ClientAuth],
    };
    signed(pki, name, &params)
}

/// A certificate for "localhost" `pki`'s authority issued a node of a
/// cluster, allowing serverAuth and clientAuth as a member's must, its
/// subject alternative names holding each of `uris` beside the host's
/// name, as a node bound to ranges presents (RULES.md D3590). Its chain
/// and key are beside `pki`'s files as `name`.pem and `name`.key.
pub fn node_certificate(pki: &Pki, name: &str, uris: &[String]) -> Identity {
    let mut params = CertificateParams::new(vec!["localhost".to_owned()]).unwrap();
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth, ExtendedKeyUsagePurpose::ClientAuth];
    params.subject_alt_names.extend(uris.iter().map(|uri| SanType::URI(uri.as_str().try_into().unwrap())));
    signed(pki, name, &params)
}

/// A certificate for "localhost" signed by its own Ed25519 key, as DER. Its
/// signature algorithm has no separate hash, so RFC 5929 §4.1 gives it no
/// `tls-server-end-point` binding.
pub fn ed25519_certificate() -> Vec<u8> {
    let key = KeyPair::generate_for(&rcgen::PKCS_ED25519).unwrap();
    CertificateParams::new(vec!["localhost".to_owned()]).unwrap().self_signed(&key).unwrap().der().to_vec()
}

/// `db`'s server settings declared, and TLS set to `mode` with `pki`'s
/// files.
pub fn secured(db: &Database, pki: &Pki, mode: &str) {
    settings::declare(db).unwrap();
    let text = |s: &str| Value::Char(s.into());
    db.set_setting(TLS, &text(mode)).unwrap();
    db.set_setting(TLS_CERTIFICATE, &text(&pki.chain.display().to_string())).unwrap();
    db.set_setting(TLS_KEY, &text(&pki.key.display().to_string())).unwrap();
}
