//! SIGHUP taking a replica group member's own certificate again (RULES.md
//! D1627). Two `turboreld`s on one machine, each a member, as
//! `replication.rs` runs them, each presenting to the other the pair
//! REPLICATION.TLS_CERTIFICATE and REPLICATION.TLS_KEY name.

use std::net::TcpListener;

use turborel_test_support::Scratch;
use turborel_test_support::tls::{Identity, Usages, issued, pki};

use crate::program::{Running, config, running};
use crate::replication::{eventually, line};

/// The command line of member `me` of the group at `ports`, as `line` makes
/// it, presenting `own` to the other member, given `--owner` as the group
/// is new.
fn member(scratch: &Scratch, (me, ports): (usize, &[u16]), (group, own): (&turborel_test_support::tls::Pki, &Identity)) -> Running {
    let mut line = line(scratch, (me, ports), group);
    for (name, file) in [("REPLICATION.TLS_CERTIFICATE", &own.chain), ("REPLICATION.TLS_KEY", &own.key)] {
        line.extend(["--set".to_owned(), format!("{name}={}", file.display())]);
    }
    let mut node = config(&line);
    node.owner = Some(turboreld::Owner { name: "OWNER".into(), password: Some("secret".into()) });
    running(node)
}

/// The diagnostics log of member `me`.
fn log(scratch: &Scratch, me: usize) -> String {
    std::fs::read_to_string(scratch.path(&format!("node{me}.log"))).unwrap_or_default()
}

/// Verifies: [EXTENSION] RULES.md D1627. The second member presents a
/// certificate of an authority the group does not trust, so the first
/// refuses it, told `connection_refused`, and takes no link from it. Its files
/// renewed in place with one of the group's authority, a real SIGHUP to the
/// process makes it take them again, told `tls_reloaded` of its file, and
/// the link made next, with the new certificate, comes up, told
/// `connected` by the first.
#[test]
fn sighup_takes_a_members_certificate_again() {
    let scratch = Scratch::new("turboreld-member-hangup");
    let (group, stray) = (pki("turboreld-member-hangup-group"), pki("turboreld-member-hangup-stray"));
    let held: Vec<TcpListener> = (0..2).map(|_| TcpListener::bind("127.0.0.1:0").unwrap()).collect();
    let ports: Vec<u16> = held.iter().map(|l| l.local_addr().unwrap().port()).collect();
    drop(held);
    let own = Identity { chain: scratch.path("second.pem"), key: scratch.path("second.key") };
    let wrong = issued(&stray, "second", Usages::Both);
    std::fs::copy(&wrong.chain, &own.chain).unwrap();
    std::fs::copy(&wrong.key, &own.key).unwrap();
    let first = member(&scratch, (1, &ports), (&group, &issued(&group, "first", Usages::Both)));
    let second = member(&scratch, (2, &ports), (&group, &own));
    assert!(eventually(|| log(&scratch, 1).contains(r#""change":"connection_refused""#)), "{}", log(&scratch, 1));
    let linked = |me: usize| log(&scratch, me).contains(r#""change":"connected""#);
    // In TLS 1.3 the dialler finishes its handshake before the listener
    // refuses its certificate, so the second may count a link the first
    // never took. The first, which verifies the second, never links.
    assert!(!linked(1), "no link came up: {}", log(&scratch, 1));
    let mended = issued(&group, "mended", Usages::Both);
    std::fs::copy(&mended.chain, &own.chain).unwrap();
    std::fs::copy(&mended.key, &own.key).unwrap();
    let hup = std::process::Command::new("kill").args(["-HUP", &std::process::id().to_string()]).status().unwrap();
    assert!(hup.success());
    let reloaded = format!(r#""event":"tls_reloaded","certificate":"{}""#, own.chain.display());
    assert!(eventually(|| log(&scratch, 2).contains(&reloaded)), "{}", log(&scratch, 2));
    assert!(eventually(|| linked(1)), "{}\n{}", log(&scratch, 1), log(&scratch, 2));
    for (_, stop, thread) in [first, second] {
        stop.send(()).unwrap();
        thread.join().unwrap().unwrap();
    }
}
