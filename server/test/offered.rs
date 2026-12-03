//! What the server's TLS offers a client (RULES.md D2756 to D2759). It
//! takes TLS 1.3 alone unless SERVER.TLS_LEAST_VERSION is 1.2, and agrees
//! keys by the groups of SERVER.TLS_KEY_EXCHANGE, a hybrid of X25519 and
//! ML-KEM-768 first by default. The client takes TLS 1.3 alone and offers
//! the same groups unless told otherwise. A server may present a
//! certificate of ML-DSA-87, which the client verifies.

use std::net::TcpStream;
use std::sync::Arc;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{ClientConfig, ClientConnection, NamedGroup, ProtocolVersion, ServerConfig, StreamOwned};
use tokio_rustls::{TlsAcceptor, TlsConnector};
use turborel::db::Database;
use turborel::value::Value;
use turborel_client::connection::{Connection, Trust};
use turborel_client::settings::{Group, LeastVersion, TlsOffer};
use turborel_client::tls;
use turborel_server::settings::TLS_LEAST_VERSION;
use turborel_test_support::tls::ml_dsa_pki;

use crate::common::{Pki, over_tls, pki, rows, secured, start, state};

/// Sets `db`'s text setting `name` to `value`.
fn text(db: &Database, name: &str, value: &str) {
    db.set_setting(name, &Value::Char(value.into())).unwrap();
}

/// The authorities of `pki`, to trust.
fn store(pki: &Pki) -> rustls::RootCertStore {
    tls::roots(Some(&pki.authority), false).unwrap()
}

/// A client's TLS trusting `pki`'s authority and offering `offer`.
fn offering(pki: &Pki, offer: &TlsOffer) -> Arc<ClientConfig> {
    tls::offering(store(pki), offer).unwrap()
}

/// A client's TLS of version 1.2 alone, trusting `pki`'s authority, as an
/// old client is.
fn tls12(pki: &Pki) -> Arc<ClientConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let versions = ClientConfig::builder_with_provider(provider).with_protocol_versions(&[&rustls::version::TLS12]).unwrap();
    Arc::new(versions.with_root_certificates(store(pki)).with_no_client_auth())
}

/// The TLS connection to the server at `server` by `config`, its handshake
/// done, or why the handshake failed.
fn handshaken(server: &crate::common::Running, config: Arc<ClientConfig>) -> Result<StreamOwned<ClientConnection, TcpStream>, String> {
    let mut tcp = TcpStream::connect(server.address).unwrap();
    let mut session = ClientConnection::new(config, ServerName::try_from("localhost").unwrap()).unwrap();
    while session.is_handshaking() {
        session.complete_io(&mut tcp).map_err(|e| e.to_string())?;
    }
    Ok(StreamOwned::new(session, tcp))
}

/// The version and group `stream`'s handshake agreed.
fn agreed(stream: &StreamOwned<ClientConnection, TcpStream>) -> (Option<ProtocolVersion>, Option<NamedGroup>) {
    (stream.conn.protocol_version(), stream.conn.negotiated_key_exchange_group().map(rustls::crypto::SupportedKxGroup::name))
}

/// Verifies: [DESIGN] RULES.md D2756. SERVER.TLS_LEAST_VERSION is 1.3 by
/// default, so a client of TLS 1.2 alone fails its handshake, while one of
/// TLS 1.3 connects. Set to 1.2, it is taken from the next connection, with
/// no restart, and the client of TLS 1.2 connects by TLS 1.2 and runs a
/// statement. Set back to 1.3, that client is refused again. A value of
/// neither is refused (SQLSTATE 22000).
#[test]
fn the_server_takes_tls_1_2_only_when_set() {
    let pki = pki("offered-least");
    let db = Database::new();
    secured(&db, &pki, "ON");
    let server = start(&db, &[]);
    assert!(handshaken(&server, tls12(&pki)).is_err(), "1.3 alone by default");
    let newest = handshaken(&server, tls::trusting(&pki.authority).unwrap()).unwrap();
    assert_eq!(agreed(&newest), (Some(ProtocolVersion::TLSv1_3), Some(NamedGroup::X25519MLKEM768)));
    text(&db, TLS_LEAST_VERSION, "1.2");
    let older = handshaken(&server, tls12(&pki)).unwrap();
    assert_eq!(older.conn.protocol_version(), Some(ProtocolVersion::TLSv1_2));
    let mut c = Connection::open(older, "X", &mut Trust).unwrap();
    assert_eq!(rows(&c.query("VALUES 1").unwrap()), ["1"]);
    text(&db, TLS_LEAST_VERSION, "1.3");
    assert!(handshaken(&server, tls12(&pki)).is_err(), "1.3 alone again");
    assert!(db.set_setting(TLS_LEAST_VERSION, &Value::Char("1.1".into())).is_err());
}

/// What the handshake of a client by `config` with a server by `server`
/// agrees, over a pipe in memory, its version or none if it fails.
fn handshake(config: Arc<ClientConfig>, server: Arc<ServerConfig>) -> Option<ProtocolVersion> {
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    runtime.block_on(async {
        let (near, far) = tokio::io::duplex(1 << 16);
        let name = ServerName::try_from("localhost").unwrap();
        let (_, connected) = tokio::join!(TlsAcceptor::from(server).accept(far), TlsConnector::from(config).connect(name, near));
        connected.ok().and_then(|s| s.get_ref().1.protocol_version())
    })
}

/// Verifies: [DESIGN] RULES.md D2758. The client takes TLS 1.3 alone by
/// default, so it refuses a server of TLS 1.2 alone. Told to take 1.2 at
/// least, it connects to that server by TLS 1.2, and to one of TLS 1.3 by
/// TLS 1.3.
#[test]
fn the_client_takes_tls_1_2_only_when_told() {
    let pki = pki("offered-client-least");
    let chain = CertificateDer::pem_file_iter(&pki.chain).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
    let key = PrivateKeyDer::from_pem_file(&pki.key).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let old = ServerConfig::builder_with_provider(provider).with_protocol_versions(&[&rustls::version::TLS12]).unwrap();
    let old = Arc::new(old.with_no_client_auth().with_single_cert(chain.clone(), key.clone_key()).unwrap());
    assert_eq!(handshake(tls::trusting(&pki.authority).unwrap(), Arc::clone(&old)), None, "1.3 alone by default");
    let told = offering(&pki, &TlsOffer { least_version: LeastVersion::Tls12, ..TlsOffer::default() });
    assert_eq!(handshake(Arc::clone(&told), old), Some(ProtocolVersion::TLSv1_2));
    let newest = turborel_server::tls::server_config((chain, key), None, &turborel_server::tls::Offer::default()).unwrap();
    assert_eq!(handshake(told, newest), Some(ProtocolVersion::TLSv1_3));
}

/// Verifies: [DESIGN] RULES.md D2757. With SERVER.TLS_KEY_EXCHANGE
/// MLKEM1024 alone, a client offering it connects, its keys agreed by
/// ML-KEM-1024, and so does one that offers it after the hybrid the server
/// does not take, after a second hello. A client offering only the
/// classical groups fails its handshake. Unknown groups, a group twice and
/// an empty list are refused (SQLCODE -301, SQLSTATE 22000), the setting
/// kept as it was. By default a client and server agree by the hybrid of
/// X25519 and ML-KEM-768.
#[test]
fn the_server_agrees_keys_by_the_groups_set() {
    let pki = pki("offered-groups");
    let db = Database::new();
    secured(&db, &pki, "ON");
    db.create_user("ANN", b"x").unwrap();
    db.set_owner("ANN").unwrap();
    let server = start(&db, &[]);
    let ann = db.session("ANN");
    ann.run("SET DATABASE SERVER.TLS_KEY_EXCHANGE = 'mlkem1024'").unwrap();
    let only = |groups: Vec<Group>| offering(&pki, &TlsOffer { key_exchange: groups, ..TlsOffer::default() });
    let agreed_by = handshaken(&server, only(vec![Group::Mlkem1024])).unwrap();
    assert_eq!(agreed(&agreed_by), (Some(ProtocolVersion::TLSv1_3), Some(NamedGroup::MLKEM1024)));
    let mut c = Connection::open(agreed_by, "ANN", &mut Trust).unwrap();
    assert_eq!(rows(&c.query("VALUES 1").unwrap()), ["1"]);
    let retried = handshaken(&server, only(vec![Group::X25519Mlkem768, Group::Mlkem1024])).unwrap();
    assert_eq!(agreed(&retried).1, Some(NamedGroup::MLKEM1024), "after a second hello");
    let classical = only(vec![Group::X25519, Group::Secp256r1, Group::Secp384r1]);
    let refused = tls::connect(server.address, ("localhost", &classical), "ANN", &mut Trust).err().unwrap();
    assert_eq!(state(&refused), ("08006", -919));
    assert!(refused.message.ends_with("the TLS handshake failed: received fatal alert: HandshakeFailure"), "{}", refused.message);
    for wrong in ["MLKEM1024,X448", "MLKEM1024,mlkem1024", "", "MLKEM1024,"] {
        let refused = ann.run(&format!("SET DATABASE SERVER.TLS_KEY_EXCHANGE = '{wrong}'")).unwrap_err();
        assert_eq!((refused.sqlcode(), refused.sqlstate().to_string()), (-301, "22000".to_owned()), "{wrong:?}");
    }
    let refused = ann.run("SET DATABASE SERVER.TLS_KEY_EXCHANGE = 'MLKEM1024,X448'").unwrap_err();
    let words = "X25519MLKEM768, SECP256R1MLKEM768, MLKEM768, MLKEM1024, X25519, SECP256R1, SECP384R1";
    assert!(
        refused.msg.ends_with(&format!("SERVER.TLS_KEY_EXCHANGE takes SOME OF {words}, BY COMMAS, not 'MLKEM1024,X448'")),
        "{}",
        refused.msg
    );
    assert!(over_tls(&server, &pki, "localhost").is_err(), "still MLKEM1024 alone");
    ann.run("SET DATABASE SERVER.TLS_KEY_EXCHANGE = DEFAULT").unwrap();
    let by_default = handshaken(&server, tls::trusting(&pki.authority).unwrap()).unwrap();
    assert_eq!(agreed(&by_default).1, Some(NamedGroup::X25519MLKEM768));
}

/// Verifies: [DESIGN] RULES.md D2759. A server presents a certificate of
/// ML-DSA-87, issued by an authority of ML-DSA-87, its key loaded by
/// aws-lc-rs's signing keys. A client trusting that authority verifies it
/// against its name and connects by TLS 1.3, the certificate it was shown
/// the server's. A client of TLS 1.2, which has no signature of ML-DSA,
/// fails its handshake though the server takes TLS 1.2. A client not
/// trusting the authority fails too (SQLSTATE 08006).
#[test]
fn a_server_presents_a_certificate_of_ml_dsa_87() {
    let pki = ml_dsa_pki("offered-ml-dsa");
    let db = Database::new();
    secured(&db, &pki, "REQUIRED");
    text(&db, TLS_LEAST_VERSION, "1.2");
    let server = start(&db, &[]);
    let mut c = over_tls(&server, &pki, "localhost").unwrap();
    assert_eq!(rows(&c.query("VALUES 1").unwrap()), ["1"]);
    let shown = handshaken(&server, tls::trusting(&pki.authority).unwrap()).unwrap();
    assert_eq!(shown.conn.protocol_version(), Some(ProtocolVersion::TLSv1_3));
    let presented = shown.conn.peer_certificates().and_then(<[_]>::first).map(|c| c.as_ref().to_vec());
    assert_eq!(presented, Some(CertificateDer::from_pem_file(&pki.chain).unwrap().as_ref().to_vec()));
    assert!(handshaken(&server, tls12(&pki)).is_err(), "no signature of ML-DSA in TLS 1.2");
    let other = self::pki("offered-ml-dsa-other");
    let config = tls::trusting(&other.authority).unwrap();
    let untrusted = tls::connect(server.address, ("localhost", &config), "X", &mut Trust).err().unwrap();
    assert_eq!(state(&untrusted).0, "08006", "{untrusted}");
}
