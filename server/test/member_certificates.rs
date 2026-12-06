//! The certificates a replica group's members present to each other, apart
//! from the one their clients see (RULES.md D1625 to D1627). Groups of
//! nodes in one process, as `replication.rs` makes them, each given
//! REPLICATION.TLS_CERTIFICATE and REPLICATION.TLS_KEY of one authority
//! while its clients are shown a certificate of another.

use tokio::runtime::Runtime;
use turborel::db::Database;
use turborel::value::Value;
use turborel_server::settings::{REPLICATION_TLS_CERTIFICATE, REPLICATION_TLS_KEY, TLS, TLS_CERTIFICATE, TLS_KEY};
use turborel_test_support::database::rows;
use turborel_test_support::tls::{Identity, Pki, Usages, issued};

use crate::common::{Scratch, over_tls, pki, start, state};
use crate::replication::{Node, eventually, on_primary, ports, schema_once, start_with};

/// The path `path` as the text a setting takes.
fn at(path: &std::path::Path) -> String {
    path.display().to_string()
}

/// The settings of a node whose clients are shown `served` over TLS, and
/// whose members are shown `member`, if given.
fn presenting(served: &Identity, member: Option<&Identity>) -> Vec<(&'static str, String)> {
    let mut set = vec![(TLS, "ON".to_owned()), (TLS_CERTIFICATE, at(&served.chain)), (TLS_KEY, at(&served.key))];
    if let Some(member) = member {
        set.extend([(REPLICATION_TLS_CERTIFICATE, at(&member.chain)), (REPLICATION_TLS_KEY, at(&member.key))]);
    }
    set
}

/// Member `me` of the group at `ports`, started on `runtime`, its members
/// verified by `members`'s authority, with the settings `set` besides.
fn node(scratch: &Scratch, (me, ports): (u32, &[u16]), (members, runtime): (&Pki, &Runtime), set: &[(&'static str, String)]) -> Node {
    let set: Vec<(&str, &str)> = set.iter().map(|(name, value)| (*name, value.as_str())).collect();
    start_with(scratch, (me, ports), (Some(members), runtime), (true, &set))
}

/// Makes Y.T on the node of `nodes` serving, holding row `k`.
fn committed(nodes: &[Node], k: u32) -> &Node {
    on_primary(nodes, |db| {
        schema_once(db, "Y", "CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (K INTEGER)")?;
        let s = db.session("Y");
        if !rows(&s, &format!("SELECT K FROM T WHERE K = {k}"))?.is_empty() {
            return Ok(());
        }
        s.run(&format!("INSERT INTO T VALUES ({k})")).map_err(|e| e.code)?;
        s.commit().map_err(|e| e.code)
    })
}

/// Whether every node of `nodes` but the one serving holds row `k` of Y.T.
fn held(nodes: &[Node], k: u32) -> bool {
    nodes.iter().filter(|n| !n.serves()).all(|backup| eventually(|| backup.rows("SELECT K FROM T") == Ok(vec![k.to_string()])))
}

/// Whether `node` was told a change of the kind `change` for TLS.
fn told(node: &Node, change: &str) -> bool {
    node.kept.all().iter().any(|e| e.contains(change) && e.contains("TLS"))
}

/// Sets `db`'s text setting `name` to `value`.
fn text(db: &Database, name: &str, value: &str) {
    db.set_setting(name, &Value::Char(value.into())).unwrap();
}

/// Verifies: [EXTENSION] RULES.md D1625, D1626. A group of three whose
/// clients are shown a certificate of one authority listing serverAuth
/// alone, as a public authority issues, and whose members present each
/// its own of another authority, listing serverAuth and clientAuth. The
/// members link and replicate, so each listener of theirs presents the
/// member's certificate and each connection to one does too. A client
/// trusting the first authority connects to a node's server over TLS,
/// while one trusting the members' authority alone fails its handshake
/// (SQLSTATE 08006), as the clients' listener presents the server's
/// certificate.
#[test]
fn members_and_clients_are_shown_certificates_of_their_own() {
    let scratch = Scratch::new("member-certificates");
    let (public, private) = (pki("member-certificates-public"), pki("member-certificates-private"));
    let served = issued(&public, "served", Usages::Server);
    let (runtime, ports) = (turborel_server::runtime::runtime(Some(2)).unwrap(), ports(3));
    let nodes: Vec<Node> = (1..=3)
        .map(|me| {
            let member = issued(&private, &format!("member{me}"), Usages::Both);
            node(&scratch, (me, &ports), (&private, &runtime), &presenting(&served, Some(&member)))
        })
        .collect();
    let first = committed(&nodes, 1);
    assert!(held(&nodes, 1), "{:?}", nodes.iter().map(|n| n.kept.all()).collect::<Vec<_>>());
    let running = start(&first.db, &[]);
    over_tls(&running, &public, "localhost").unwrap().terminate().unwrap();
    assert_eq!(state(&over_tls(&running, &private, "localhost").err().unwrap()).0, "08006", "the members' certificate is not shown");
    drop(running);
    for node in nodes {
        node.stop();
    }
}

/// Verifies: [EXTENSION] RULES.md D1625. A member that presents the
/// certificate its clients are shown, its own pair unset so the server's
/// is presented, is refused by a member of the group's authority. That
/// member's listener refuses it, told `connection_refused` for TLS, and its
/// link to it fails, told `disconnected` for TLS, as the certificate it
/// presents as a listener is not of the members' authority either. No link
/// comes up between them.
#[test]
fn a_member_presenting_the_clients_certificate_is_refused() {
    let scratch = Scratch::new("member-certificates-refused");
    let (public, private) = (pki("member-certificates-refused-public"), pki("member-certificates-refused-private"));
    let served = Identity { chain: public.chain.clone(), key: public.key.clone() };
    let (runtime, ports) = (turborel_server::runtime::runtime(Some(2)).unwrap(), ports(2));
    let member = issued(&private, "member", Usages::Both);
    let first = node(&scratch, (1, &ports), (&private, &runtime), &presenting(&served, Some(&member)));
    let stray = node(&scratch, (2, &ports), (&private, &runtime), &presenting(&served, None));
    assert!(eventually(|| told(&first, "ConnectionRefused") && told(&first, "Disconnected")), "{:?}", first.kept.all());
    assert!(!first.kept.all().iter().any(|e| e.contains("Connected { member")), "no link came up: {:?}", first.kept.all());
    stray.stop();
    first.stop();
}

/// Verifies: [EXTENSION] RULES.md D1627. A member presenting a certificate
/// of another authority is refused, until its REPLICATION.TLS_CERTIFICATE
/// and REPLICATION.TLS_KEY are set to one of the group's. The new pair is
/// taken as its links are next made and taken, told `tls_reloaded`, and
/// both links come up, though a reload between the two settings, of a key
/// not the certificate's, may be told failed. Renewed in place and taken
/// again when asked, as on SIGHUP, the member's files are taken. One of the
/// pair emptied is refused, told `tls_reload_failed`, and the links up go
/// on.
#[test]
fn a_members_certificate_is_taken_again() {
    let scratch = Scratch::new("member-certificates-reload");
    let (public, private, stray) =
        (pki("member-certificates-reload-public"), pki("member-certificates-reload-private"), pki("member-certificates-reload-stray"));
    let served = issued(&public, "served", Usages::Server);
    let (runtime, ports) = (turborel_server::runtime::runtime(Some(2)).unwrap(), ports(2));
    let first = node(&scratch, (1, &ports), (&private, &runtime), &presenting(&served, Some(&issued(&private, "first", Usages::Both))));
    let second = node(&scratch, (2, &ports), (&private, &runtime), &presenting(&served, Some(&issued(&stray, "second", Usages::Both))));
    assert!(eventually(|| told(&first, "ConnectionRefused")), "{:?}", first.kept.all());
    let mended = issued(&private, "mended", Usages::Both);
    text(&second.db, REPLICATION_TLS_CERTIFICATE, &at(&mended.chain));
    text(&second.db, REPLICATION_TLS_KEY, &at(&mended.key));
    let linked = |node: &Node| node.kept.all().iter().any(|e| e.contains("Connected { member"));
    assert!(eventually(|| linked(&first) && linked(&second)), "{:?} {:?}", first.kept.all(), second.kept.all());
    assert!(second.kept.of("TlsReloaded").iter().any(|e| e.contains("mended.pem")), "{:?}", second.kept.all());
    let renewed = issued(&private, "renewed", Usages::Both);
    std::fs::copy(&renewed.chain, &mended.chain).unwrap();
    std::fs::copy(&renewed.key, &mended.key).unwrap();
    assert!(second.replica.transport().reload_tls(), "renewed in place");
    text(&second.db, REPLICATION_TLS_KEY, "");
    assert!(!second.replica.transport().reload_tls(), "half the pair");
    assert!(second.kept.of("TlsReloadFailed").iter().any(|e| e.contains("set together")), "{:?}", second.kept.all());
    let nodes = [first, second];
    committed(&nodes, 2);
    assert!(held(&nodes, 2), "the links up go on: {:?}", nodes.iter().map(|n| n.kept.all()).collect::<Vec<_>>());
    for node in nodes {
        node.stop();
    }
}

/// Verifies: [EXTENSION] RULES.md D1627. A backup's owner renews its
/// member certificate from SQL, SET DATABASE REPLICATION.TLS_CERTIFICATE
/// and REPLICATION.TLS_KEY run at the backup, as the settings are the
/// node's and logged nowhere. Its primary stopped and started again, the
/// link it makes to the backup is taken with the new pair, told
/// `tls_reloaded` of the new file, and comes up.
#[test]
fn a_backups_owner_renews_its_member_certificate() {
    let scratch = Scratch::new("member-certificates-backup");
    let (public, private) = (pki("member-certificates-backup-public"), pki("member-certificates-backup-private"));
    let served = issued(&public, "served", Usages::Server);
    let (runtime, ports) = (turborel_server::runtime::runtime(Some(2)).unwrap(), ports(2));
    let set = |me: u32| presenting(&served, Some(&issued(&private, &format!("member{me}"), Usages::Both)));
    let mut nodes: Vec<Node> = (1..=2).map(|me| node(&scratch, (me, &ports), (&private, &runtime), &set(me))).collect();
    on_primary(&nodes, |db| {
        if db.owner().map_err(|e| e.code)?.is_none() {
            db.create_user("OWNER", b"x").map_err(|e| e.code)?;
            db.set_owner("OWNER").map_err(|e| e.code)?;
        }
        Ok(())
    });
    committed(&nodes, 1);
    assert!(held(&nodes, 1));
    let me = nodes.iter().position(|n| !n.serves()).unwrap();
    let backup = nodes.remove(me);
    let renewed = issued(&private, "renewed", Usages::Both);
    let owner = backup.db.session("OWNER");
    for (name, file) in [(REPLICATION_TLS_CERTIFICATE, &renewed.chain), (REPLICATION_TLS_KEY, &renewed.key)] {
        owner.run(&format!("SET DATABASE {name} = '{}'", at(file))).unwrap();
    }
    drop(owner);
    let primary = nodes.remove(0);
    let other = if me == 0 { 2 } else { 1 };
    primary.stop();
    let set: Vec<(&str, String)> = set(other);
    let set: Vec<(&str, &str)> = set.iter().map(|(name, value)| (*name, value.as_str())).collect();
    let again = start_with(&scratch, (other, &ports), (Some(&private), &runtime), (false, &set));
    let linked = |node: &Node| node.kept.all().iter().any(|e| e.contains("Connected { member"));
    assert!(eventually(|| linked(&again)), "{:?} {:?}", again.kept.all(), backup.kept.all());
    assert!(backup.kept.of("TlsReloaded").iter().any(|e| e.contains("renewed.pem")), "{:?}", backup.kept.all());
    again.stop();
    backup.stop();
}
