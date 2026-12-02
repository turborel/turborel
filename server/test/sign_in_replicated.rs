//! How a user signs in, on every replica of a group (RULES.md D2730, D57).
//! The primary's users and their ways of signing in reach each backup, and
//! each node's own mechanisms refuse a certificate of a password user and
//! a password of a certificate user, before a node is opened again from
//! its files and after.

use turborel::db::{Database, SignIn};
use turborel_protocol::scram::Client;
use turborel_server::auth::{Authenticator, Peer, Step};
use turborel_server::certificate::Certificate;
use turborel_server::password::{Password, Pbkdf2};
use turborel_server::scram::Scram;

use crate::common::{FEW_ITERATIONS, Scratch, pki};
use crate::replication::{Node, eventually, on_primary, ports, start};

/// The refusal of a wrong password, or of a user not there.
const WRONG: &str = "[DESIGN] the user or the password is wrong";

/// The refusal of a certificate of another user.
const ANOTHER: &str = "[DESIGN] the certificate is not of the user named";

/// The step that ends `user`'s login by `scram-sha-256` with `password`,
/// against `db`, its proof sent.
fn by_scram(db: &Database, credentials: &Pbkdf2, (user, password): (&str, &str)) -> Step {
    let scram = Scram::new(db.clone(), credentials).unwrap();
    let mut exchange = scram.begin(user, &Peer::local());
    let mut client = Client::new("", password);
    let Step::Challenge(server_first) = exchange.step(&client.first("abcdefgh")) else { panic!("no server-first") };
    exchange.step(&client.answer(&server_first).unwrap())
}

/// Checks the mechanisms of `node` against its users. A certificate naming
/// PAT, who signs in by password, is refused as another's is, and one
/// naming CARL, who signs in by certificate, is taken. CARL's password is
/// refused by `password` and `scram-sha-256` as a wrong one is, and PAT's
/// is taken.
fn checked(node: &Node, credentials: &Pbkdf2) {
    let db = &node.db;
    let named = |name: &str| Peer { certificate: Some(name.to_owned()), ..Peer::local() };
    let certificate = Certificate::new(db.clone());
    assert_eq!(certificate.begin("PAT", &named("pat")).step(b""), Step::Refuse(ANOTHER.into()));
    assert_eq!(certificate.begin("CARL", &named("carl")).step(b""), Step::Accept("CARL".into()));
    let password = Password::new(db.clone(), credentials).unwrap();
    assert_eq!(password.begin("CARL", &Peer::local()).step(b"carl's"), Step::Refuse(WRONG.into()));
    assert_eq!(password.begin("PAT", &Peer::local()).step(b"pat's"), Step::Accept("PAT".into()));
    assert_eq!(by_scram(db, credentials, ("CARL", "carl's")), Step::Refuse(WRONG.into()));
    assert!(matches!(by_scram(db, credentials, ("PAT", "pat's")), Step::Challenge(_)), "the server's signature, then Ready");
}

/// Verifies: [EXTENSION] RULES.md D2730, D2732, D2733, D57. On a group of
/// three nodes, the primary makes PAT a user of passwords and CARL one of
/// certificates, his password dropped as he is changed to it. Each node,
/// the backups among them, holds how each signs in, and its own
/// `certificate`, `password` and `scram-sha-256` refuse a certificate of
/// PAT and a password of CARL as a wrong proof is refused. A backup stopped
/// and opened again from its files holds them and refuses alike.
#[test]
fn every_replica_signs_users_in_by_their_own_mechanisms() {
    let scratch = Scratch::new("sign-in-replicas");
    let pki = pki("sign-in-replicas-pki");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let ports = ports(3);
    let mut nodes: Vec<Node> = (1..=3).map(|me| start(&scratch, (me, &ports), Some(&pki), &runtime, true)).collect();
    let credentials = Pbkdf2::new(FEW_ITERATIONS);
    on_primary(&nodes, |db| {
        if !db.is_user("CARL").map_err(|e| e.code)? {
            for (user, password) in [("PAT", "pat's"), ("CARL", "carl's")] {
                db.create_user(user, credentials.make(password).unwrap().as_bytes()).map_err(|e| e.code)?;
            }
        }
        db.set_sign_in("CARL", SignIn::Certificate, None).map_err(|e| e.code)
    });
    for node in &nodes {
        assert!(eventually(|| node.db.sign_in("CARL").ok().flatten() == Some(SignIn::Certificate)), "{:?}", node.kept.all());
        assert_eq!(node.db.sign_in("PAT").unwrap(), Some(SignIn::Password));
        checked(node, &credentials);
    }
    let backup = nodes.iter().position(|n| !n.serves()).unwrap();
    let me = u32::try_from(nodes[backup].replica.transport().me().0).unwrap();
    nodes.remove(backup).stop();
    let again = start(&scratch, (me, &ports), Some(&pki), &runtime, false);
    let kept = eventually(|| again.db.sign_in("CARL").ok().flatten() == Some(SignIn::Certificate));
    assert!(kept, "held again: {:?}", again.kept.all());
    checked(&again, &credentials);
    again.stop();
    for node in nodes {
        node.stop();
    }
}
