//! A client certificate and key held in memory (RULES.md D2560), what the
//! certificate says and its expiry (D2561), and credentials replaced for a
//! pool's next connections (D2562).

use std::fmt::Write;
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, SignIn};
use turborel::value::Value;
use turborel_client::pool::{Pool, PoolConfig};
use turborel_client::settings::{Options, Settings};
use turborel_client::tls::identity::{Credentials, Identity};
use turborel_server::certificate::Certificate;
use turborel_server::settings::TLS_CLIENT_CA;
use turborel_test_support::server::Running;
use turborel_test_support::tls::{Held, Pki, client_in_memory};

use crate::common::{pki, rows, secured, start_with};

/// The settings of the URI `uri`, read with no environment.
fn settings(uri: &str) -> Settings {
    Settings::resolve_in(&Options::from_uri(uri).unwrap(), |_| None).unwrap()
}

/// A server whose users ANN and BOB sign in by certificate alone
/// (D2732), certificates of `pki`'s authority.
fn server(pki: &Pki) -> Running {
    let db = Database::new();
    secured(&db, pki, "ON");
    db.set_setting(TLS_CLIENT_CA, &Value::Char(pki.authority.display().to_string().into())).unwrap();
    db.create_user("ANN", b"unused").unwrap();
    db.create_user("BOB", b"unused").unwrap();
    for user in ["ANN", "BOB"] {
        db.set_sign_in(user, SignIn::Certificate, None).unwrap();
    }
    db.schema("CREATE SCHEMA AUTHORIZATION ANN CREATE TABLE T (K INTEGER)").unwrap();
    start_with(&db, &[], vec![Arc::new(Certificate::new(db.clone()))])
}

/// Settings of ANN at `at` over TLS that present `identity`, and no file.
fn presenting(at: std::net::SocketAddr, identity: Identity) -> Settings {
    let mut s = settings(&format!("turborel://ANN@{at}/?tls_mode=require"));
    s.tls.credentials = Some(Credentials::new(identity));
    s
}

/// The base64 lines of the PEM `pem`, its armour left out.
fn base64_lines(pem: &str) -> Vec<&str> {
    pem.lines().filter(|l| !l.starts_with("-----") && l.len() > 16).collect()
}

/// Whether a file under `dir`, `depth` levels down at most, holds `key`
/// as DER or a line of its PEM. Files that vanish or cannot be read as
/// other tests run are passed over.
fn written_under(dir: &Path, depth: usize, held: &Held) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    entries.flatten().any(|entry| {
        let Ok(kind) = entry.file_type() else { return false };
        if kind.is_dir() {
            return depth > 0 && written_under(&entry.path(), depth - 1, held);
        }
        let small = entry.metadata().is_ok_and(|m| kind.is_file() && m.len() <= 1 << 20);
        let Some(bytes) = small.then(|| std::fs::read(entry.path()).ok()).flatten() else { return false };
        let has = |needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
        has(&held.key_der) || base64_lines(&held.key_pem).iter().any(|l| has(l.as_bytes()))
    })
}

/// Verifies: [EXTENSION] RULES.md D2560, D2561. A certificate and key
/// held in memory sign the user in by `certificate`, as PEM and as DER, the
/// settings naming no file. The key is written to no file under the
/// temporary directory or the working directory. The DER given is not
/// kept, so wiping it after the identity is made leaves the identity
/// whole. What the certificate says is read, its subject, its common name
/// and rcgen's validity, a UTCTime and a GeneralizedTime.
#[test]
fn a_certificate_held_in_memory_signs_in_and_touches_no_file() {
    let pki = pki("client-tls-memory");
    let server = server(&pki);
    let ann = client_in_memory(&pki, "ANN", None);
    let from_pem = Identity::from_pem(ann.chain_pem.as_bytes(), ann.key_pem.as_bytes()).unwrap();
    let mut key = ann.key_der.clone();
    let from_der = Identity::from_der(&[ann.chain_der.as_slice()], &key).unwrap();
    key.fill(0);
    for identity in [from_pem, from_der] {
        let s = presenting(server.address, identity);
        assert!(s.tls.certificate.is_none() && s.tls.key.is_none());
        let described = s.tls.presented().unwrap().unwrap();
        assert_eq!((described.subject.as_str(), described.common_name.as_deref()), ("CN=ANN", Some("ANN")));
        assert_eq!(described.not_before.to_string(), "1975-01-01 00:00:00 UTC");
        assert_eq!(described.not_after.to_string(), "4096-01-01 00:00:00 UTC");
        let mut proved = s.connect().unwrap();
        assert_eq!(proved.authorization(), "ANN");
        assert_eq!(rows(&proved.query("SELECT COUNT(*) FROM T").unwrap()), ["0"]);
        proved.terminate().unwrap();
    }
    assert!(!written_under(&std::env::temp_dir(), 3, &ann), "the key was written under the temporary directory");
    assert!(!written_under(&std::env::current_dir().unwrap(), 3, &ann), "the key was written under the working directory");
}

/// Verifies: [EXTENSION] RULES.md D2561. A certificate held in memory that
/// expired is refused before any connection is made, SQLSTATE 08001,
/// saying whose and when. The address has no server, so the refusal is
/// not the server's. The accessor shows the expiry beforehand.
#[test]
fn an_expired_certificate_is_refused_before_connecting() {
    let pki = pki("client-tls-memory-expired");
    let old = client_in_memory(&pki, "ANN", Some(((2000, 1, 1), (2001, 1, 1))));
    let identity = Identity::from_pem(old.chain_pem.as_bytes(), old.key_pem.as_bytes()).unwrap();
    assert_eq!(identity.certificate().not_after.to_string(), "2001-01-01 00:00:00 UTC");
    let nowhere = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let refused = presenting(nowhere, identity).connect().unwrap_err();
    assert_eq!(refused.sqlstate, "08001");
    assert_eq!(refused.message, "the client certificate of CN=ANN expired at 2001-01-01 00:00:00 UTC");
}

/// Verifies: [EXTENSION] RULES.md D2560. A key that is not its
/// certificate's is refused as the identity is made, before any
/// connection, as PEM and as DER, saying whose certificate. A chain of no
/// certificate, a key that cannot be read, a key cut short and a
/// certificate not of X.509 are refused, and no failure quotes the key.
#[test]
fn a_key_not_of_its_certificate_is_refused() {
    let pki = pki("client-tls-memory-mismatch");
    let (ann, bob) = (client_in_memory(&pki, "ANN", None), client_in_memory(&pki, "BOB", None));
    let mismatch = "the private key held in memory is not the key of the certificate of CN=ANN";
    let pem = Identity::from_pem(ann.chain_pem.as_bytes(), bob.key_pem.as_bytes()).unwrap_err();
    assert_eq!((pem.sqlstate.as_str(), pem.message.as_str()), ("08001", mismatch));
    assert_eq!(Identity::from_der(&[ann.chain_der.as_slice()], &bob.key_der).unwrap_err().message, mismatch);
    assert!(Identity::from_pem(b"", ann.key_pem.as_bytes()).unwrap_err().message.contains("holds no certificate"));
    let bent = ann.key_pem.replacen('M', "!", 1);
    for unread in [
        Identity::from_pem(ann.chain_pem.as_bytes(), bent.as_bytes()).unwrap_err(),
        Identity::from_der(&[ann.chain_der.as_slice()], b"not a key").unwrap_err(),
    ] {
        assert!(unread.message.starts_with("the private key held in memory cannot be read"), "{}", unread.message);
        assert!(base64_lines(&ann.key_pem).iter().all(|l| !unread.message.contains(l)));
    }
    let cut = Identity::from_der(&[ann.chain_der.as_slice()], &ann.key_der[..20]).unwrap_err();
    assert!(cut.message.starts_with("cannot present the certificate of CN=ANN"), "{}", cut.message);
    let not_x509 = Identity::from_der(&[&b"\x30\x00"[..]], &ann.key_der).unwrap_err();
    assert!(not_x509.message.contains("cannot be read as an X.509 certificate"), "{}", not_x509.message);
}

/// Verifies: [EXTENSION] RULES.md D2560. The `Debug` of an identity, of
/// credentials, of the TLS settings and of the settings shows the subject
/// and never a byte of the key, as PEM, as DER in decimal or as
/// hexadecimal.
#[test]
fn debug_output_shows_no_key_bytes() {
    let pki = pki("client-tls-memory-debug");
    let ann = client_in_memory(&pki, "ANN", None);
    let identity = Identity::from_der(&[ann.chain_der.as_slice()], &ann.key_der).unwrap();
    let s = presenting("127.0.0.1:7422".parse().unwrap(), identity.clone());
    let shown = [format!("{identity:?}"), format!("{:?}", s.tls.credentials), format!("{:?}", s.tls), format!("{s:?}")];
    assert!(shown[0].contains("CN=ANN") && shown[2].contains("CN=ANN"), "{shown:?}");
    let tail = &ann.key_der[ann.key_der.len() - 24..];
    let decimal = format!("{tail:?}");
    let hex = tail.iter().fold(String::new(), |mut out, b| {
        write!(out, "{b:02x}").unwrap();
        out
    });
    for text in &shown {
        assert!(!text.contains(decimal.trim_matches(['[', ']'])), "{text}");
        assert!(!text.to_lowercase().contains(&hex), "{text}");
        assert!(base64_lines(&ann.key_pem).iter().all(|l| !text.contains(l)), "{text}");
    }
}

/// Verifies: [EXTENSION] RULES.md D2562. Credentials replaced in settings
/// a pool makes connections by reach the pool's next connection, without
/// the settings made again, and the connection handed out before goes on.
/// An expired identity put in refuses the next connection alone, and a
/// renewed one, of a new key, signs it in.
#[test]
fn credentials_are_replaced_in_a_pool() {
    let pki = pki("client-tls-memory-pool");
    let server = server(&pki);
    let first = client_in_memory(&pki, "ANN", None);
    let s = presenting(server.address, Identity::from_pem(first.chain_pem.as_bytes(), first.key_pem.as_bytes()).unwrap());
    let credentials = s.tls.credentials.clone().unwrap();
    let pool = Pool::new(s, PoolConfig::default());
    let mut held = pool.get().unwrap();
    let old = client_in_memory(&pki, "ANN", Some(((2000, 1, 1), (2001, 1, 1))));
    credentials.replace(Identity::from_der(&[old.chain_der.as_slice()], &old.key_der).unwrap()).unwrap();
    let refused = pool.get().err().unwrap();
    assert!(refused.message.contains("expired at 2001-01-01"), "{}", refused.message);
    assert_eq!(rows(&held.query("SELECT COUNT(*) FROM T").unwrap()), ["0"], "the connection handed out goes on");
    assert_eq!(held.authorization(), "ANN");
    let fresh = client_in_memory(&pki, "ANN", None);
    let identity = Identity::from_pem(fresh.chain_pem.as_bytes(), fresh.key_pem.as_bytes()).unwrap();
    credentials.replace(identity.clone()).unwrap();
    assert_eq!(credentials.current().unwrap(), identity);
    let mut next = pool.get().unwrap();
    assert_eq!(rows(&next.query("SELECT COUNT(*) FROM T").unwrap()), ["0"]);
    assert_eq!(next.authorization(), "ANN");
    assert_eq!(pool.counts().unwrap(), (2, 0));
}
