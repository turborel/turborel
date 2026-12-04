//! A user's certificate cutoff on every replica of a group (RULES.md D3022,
//! D57). The primary's cutoff reaches each backup, and each node's own
//! mechanism `certificate` refuses a certificate issued before it and takes
//! one issued after it, before a node is opened again from its files and
//! after.

use turborel_server::auth::{Authenticator, Peer, Step};
use turborel_server::certificate::Certificate;

use crate::common::{Scratch, pki};
use crate::replication::{Node, eventually, on_primary, ports, start};

/// The cutoff, 2025-01-01 00:00:00 UTC, in microseconds from the Unix
/// epoch.
const CUTOFF: i64 = 1_735_689_600_000_000;
/// A notBefore a second before the cutoff, in seconds.
const BEFORE: i64 = 1_735_689_599;
/// A notBefore at the cutoff, in seconds.
const AT: i64 = 1_735_689_600;

/// Checks the mechanism `certificate` of `node`. CARL's certificate issued
/// before his cutoff is refused as superseded, and one issued at it is
/// taken.
fn checked(node: &Node) {
    let issued = |at: i64| Peer { certificate: Some("carl".to_owned()), issued: Some(at), ..Peer::local() };
    let certificate = Certificate::new(node.db.clone());
    let superseded = Step::Superseded("[EXTENSION] the certificate was issued before CARL's cutoff".into());
    assert_eq!(certificate.begin("CARL", &issued(BEFORE)).step(b""), superseded);
    assert_eq!(certificate.begin("CARL", &issued(AT)).step(b""), Step::Accept("CARL".into()));
}

/// Verifies: [EXTENSION] RULES.md D3022, D3023, D57. On a group of three
/// nodes, the primary makes CARL a user of certificates and sets his
/// cutoff. Each node, the backups among them, holds the cutoff, and its
/// own `certificate` refuses his certificate issued before it and takes
/// one issued at it. A backup stopped and opened again from its files
/// holds it and refuses alike.
#[test]
fn every_replica_refuses_certificates_issued_before_the_cutoff() {
    let scratch = Scratch::new("cutoff-replicas");
    let pki = pki("cutoff-replicas-pki");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let ports = ports(3);
    let mut nodes: Vec<Node> = (1..=3).map(|me| start(&scratch, (me, &ports), Some(&pki), &runtime, true)).collect();
    on_primary(&nodes, |db| {
        if !db.is_user("CARL").map_err(|e| e.code)? {
            db.create_user("CARL", b"").map_err(|e| e.code)?;
        }
        db.refuse_certificates_before("CARL", Some(CUTOFF)).map_err(|e| e.code)
    });
    for node in &nodes {
        assert!(eventually(|| node.db.certificate_cutoff("CARL").ok().flatten() == Some(CUTOFF)), "{:?}", node.kept.all());
        checked(node);
    }
    let backup = nodes.iter().position(|n| !n.serves()).unwrap();
    let me = nodes[backup].replica.transport().me().0;
    nodes.remove(backup).stop();
    let again = start(&scratch, (me, &ports), Some(&pki), &runtime, false);
    let kept = eventually(|| again.db.certificate_cutoff("CARL").ok().flatten() == Some(CUTOFF));
    assert!(kept, "held again: {:?}", again.kept.all());
    checked(&again);
    again.stop();
    for node in nodes {
        node.stop();
    }
}
