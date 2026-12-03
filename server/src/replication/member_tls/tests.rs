//! Unit tests of the files a member presents (RULES.md R-TEST-1): which
//! pair it takes, the pair refused when half set, the certificate refused
//! when it cannot serve a member, the files taken again, and the TLS
//! version its links take.

use std::sync::Arc;

use rustls::ProtocolVersion;
use rustls::pki_types::ServerName;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use turborel::db::Database;
use turborel::error::Code;
use turborel::value::Value;
use turborel_test_support::tls::{Pki, Usages, issued, pki};

use super::{Named, Security};
use crate::settings::{self, REPLICATION_CA, REPLICATION_TLS, REPLICATION_TLS_CERTIFICATE, REPLICATION_TLS_KEY, TLS_CERTIFICATE, TLS_KEY};

/// Sets `db`'s text setting `name` to `value`.
fn text(db: &Database, name: &str, value: &str) {
    db.set_setting(name, &Value::Char(value.into())).unwrap();
}

/// A database with the replica's and the server's settings declared, its
/// members verified by `pki`'s authority, and `given` set.
fn configured(pki: &Pki, given: &[(&str, &str)]) -> Database {
    let db = Database::new();
    settings::declare_replication(&db).unwrap();
    settings::declare(&db).unwrap();
    text(&db, REPLICATION_CA, &pki.authority.display().to_string());
    for (name, value) in given {
        text(&db, name, value);
    }
    db
}

/// The path `path` as the text a setting takes.
fn at(path: &std::path::Path) -> String {
    path.display().to_string()
}

/// Verifies: [EXTENSION] RULES.md D1625. A member presents
/// REPLICATION.TLS_CERTIFICATE and REPLICATION.TLS_KEY where they are set,
/// whatever the server's pair, and SERVER.TLS_CERTIFICATE and
/// SERVER.TLS_KEY where neither is, as a group set up before the pair did.
/// With REPLICATION.TLS OFF there is no TLS to take.
#[test]
fn a_member_presents_its_own_pair_or_else_the_servers() {
    let authority = pki("member-tls-pair");
    let server = [(TLS_CERTIFICATE, "s.pem"), (TLS_KEY, "s.key")];
    let unset = Named::of(&configured(&authority, &server));
    assert_eq!((unset.presented().unwrap(), unset.own), (("s.pem", "s.key"), false), "the server's, as before");
    let own = configured(&authority, &[server[0], server[1], (REPLICATION_TLS_CERTIFICATE, "m.pem"), (REPLICATION_TLS_KEY, "m.key")]);
    let named = Named::of(&own);
    assert_eq!((named.presented().unwrap(), named.own), (("m.pem", "m.key"), true));
    text(&own, TLS_CERTIFICATE, "other.pem");
    assert_eq!(Named::of(&own), named, "the server's pair is none of the member's");
    assert!(Security::of(&configured(&authority, &[(REPLICATION_TLS, "OFF")])).unwrap().is_none());
}

/// Verifies: [EXTENSION] RULES.md D1625. One of REPLICATION.TLS_CERTIFICATE
/// and REPLICATION.TLS_KEY set without the other is refused (SQLCODE -910),
/// saying so, though the server's pair is set. So is a member with no
/// pair at all, or no REPLICATION.CA.
#[test]
fn one_of_the_pair_alone_is_refused() {
    let authority = pki("member-tls-half");
    let (chain, key) = (at(&authority.chain), at(&authority.key));
    let server = [(TLS_CERTIFICATE, chain.as_str()), (TLS_KEY, key.as_str())];
    for half in [(REPLICATION_TLS_CERTIFICATE, chain.as_str()), (REPLICATION_TLS_KEY, key.as_str())] {
        let error = Security::of(&configured(&authority, &[server[0], server[1], half])).err().unwrap();
        assert_eq!(error.code, Code::Api, "{half:?}");
        assert!(error.msg.contains("set together or not at all"), "{error:?}");
    }
    assert_eq!(Security::of(&configured(&authority, &[])).err().map(|e| e.code), Some(Code::Api), "no pair");
    let db = configured(&authority, &server);
    text(&db, REPLICATION_CA, "");
    assert_eq!(Security::of(&db).err().map(|e| e.code), Some(Code::Api), "no authorities");
}

/// Verifies: [EXTENSION] RULES.md D1626. A member's certificate listing
/// serverAuth alone, or clientAuth alone, is refused as it is taken
/// (SQLCODE -915), saying which it lacks and that the members' own pair is
/// set apart from the clients'. The same holds of the server's pair when
/// the member presents it. One listing both, or none at all, is taken.
#[test]
fn a_member_certificate_serves_both_ends() {
    let authority = pki("member-tls-usage");
    let taken = |identity: &turborel_test_support::tls::Identity, own: bool| {
        let (chain, key) = (at(&identity.chain), at(&identity.key));
        let pair = if own { [REPLICATION_TLS_CERTIFICATE, REPLICATION_TLS_KEY] } else { [TLS_CERTIFICATE, TLS_KEY] };
        Security::of(&configured(&authority, &[(pair[0], &chain), (pair[1], &key)])).map(|s| s.is_some())
    };
    let server_only = issued(&authority, "server-only", Usages::Server);
    for own in [true, false] {
        let error = taken(&server_only, own).err().unwrap();
        assert_eq!(error.code, Code::Io);
        let said = error.msg.contains("lacks the extended key usage clientAuth.") && error.msg.contains("REPLICATION.TLS_CERTIFICATE");
        assert!(said, "{error:?}");
    }
    let client_only = taken(&issued(&authority, "client-only", Usages::Client), true).err().unwrap();
    assert!(client_only.msg.contains("lacks the extended key usage serverAuth."), "{client_only:?}");
    assert!(taken(&issued(&authority, "both", Usages::Both), true).unwrap());
    let unrestricted = turborel_test_support::tls::Identity { chain: authority.chain.clone(), key: authority.key.clone() };
    assert!(taken(&unrestricted, true).unwrap(), "no extended key usage serves any purpose");
}

/// Verifies: [EXTENSION] RULES.md D1627. A member's TLS takes its files
/// again when asked, their contents renewed in place. A certificate that
/// cannot serve a member, or one of the pair emptied, is refused and the
/// TLS keeps what it had. A change of the settings is taken as a link is
/// next made or taken, and once only, the files tried remembered.
#[test]
fn the_member_files_are_taken_again() {
    let authority = pki("member-tls-reload");
    let first = issued(&authority, "first", Usages::Both);
    let (chain, key) = (at(&first.chain), at(&first.key));
    let db = configured(&authority, &[(REPLICATION_TLS_CERTIFICATE, &chain), (REPLICATION_TLS_KEY, &key)]);
    let security = Security::of(&db).unwrap().unwrap();
    let renewed = issued(&authority, "renewed", Usages::Both);
    std::fs::copy(&renewed.chain, &first.chain).unwrap();
    std::fs::copy(&renewed.key, &first.key).unwrap();
    assert!(security.reload(), "renewed in place");
    let server_only = issued(&authority, "renewed-badly", Usages::Server);
    std::fs::copy(&server_only.chain, &first.chain).unwrap();
    std::fs::copy(&server_only.key, &first.key).unwrap();
    assert!(!security.reload(), "serverAuth alone");
    let second = issued(&authority, "second", Usages::Both);
    text(&db, REPLICATION_TLS_CERTIFICATE, &at(&second.chain));
    text(&db, REPLICATION_TLS_KEY, &at(&second.key));
    drop(security.connector());
    assert_eq!(*security.tried.lock().unwrap(), Named::of(&db), "tried as the settings changed");
    drop(security.acceptor());
    text(&db, REPLICATION_TLS_KEY, "");
    assert!(!security.reload(), "half the pair");
    drop(security.acceptor());
}

/// The versions of TLS the handshake of a client by `connector` with a
/// server by `acceptor` gives the server's end and the client's, over a
/// pipe in memory, none for an end that fails.
fn handshake(acceptor: &TlsAcceptor, connector: &TlsConnector) -> (Option<ProtocolVersion>, Option<ProtocolVersion>) {
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    runtime.block_on(async {
        let (near, far) = tokio::io::duplex(1 << 16);
        let name = ServerName::try_from("localhost").unwrap();
        let (served, connected) = tokio::join!(acceptor.accept(far), connector.connect(name, near));
        (served.ok().and_then(|s| s.get_ref().1.protocol_version()), connected.ok().and_then(|s| s.get_ref().1.protocol_version()))
    })
}

/// Verifies: [EXTENSION] RULES.md D57, D2755. A member's links are TLS
/// 1.3 alone, both ends of each, since every member is Turborel and needs
/// no older version. Two members link by TLS 1.3. A peer of TLS 1.2 alone
/// is refused by a member's listener, and a member connecting to a
/// listener of TLS 1.2 alone refuses it, each end failing its handshake.
/// Without the change both links were made by TLS 1.2.
#[test]
fn a_member_links_by_tls_1_3_alone() {
    let authority = pki("member-tls-13");
    let (chain, key) = (at(&authority.chain), at(&authority.key));
    let security = Security::of(&configured(&authority, &[(TLS_CERTIFICATE, &chain), (TLS_KEY, &key)])).unwrap().unwrap();
    let both = Some(ProtocolVersion::TLSv1_3);
    assert_eq!(handshake(&security.acceptor(), &security.connector()), (both, both), "member to member");
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let (identity, roots) = (crate::tls::identity(&chain, &key).unwrap(), crate::tls::roots(&at(&authority.authority)).unwrap());
    let client = rustls::ClientConfig::builder_with_provider(Arc::clone(&provider)).with_protocol_versions(&[&rustls::version::TLS12]);
    let client = client.unwrap().with_root_certificates(roots).with_client_auth_cert(identity.0.clone(), identity.1.clone_key());
    assert_eq!(handshake(&security.acceptor(), &TlsConnector::from(Arc::new(client.unwrap()))), (None, None), "a peer of TLS 1.2 alone");
    let server = rustls::ServerConfig::builder_with_provider(provider).with_protocol_versions(&[&rustls::version::TLS12]).unwrap();
    let server = server.with_no_client_auth().with_single_cert(identity.0, identity.1).unwrap();
    assert_eq!(handshake(&TlsAcceptor::from(Arc::new(server)), &security.connector()), (None, None), "a listener of TLS 1.2 alone");
}
