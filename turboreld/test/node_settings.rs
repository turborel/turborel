//! A group of replicas started from configuration files, each member's
//! file giving the node's own settings (RULES.md D57, D3320). Each member,
//! primary or backup, sets them as it starts, shows them in
//! INFORMATION_SCHEMA.SETTINGS as NODE, and tells the others its room under
//! its own STORAGE.MAX_BYTES, so the primary refuses a change any member
//! has no room for. That holds after a member restarts and after the
//! primary fails over, and so does USERS.PINNED, so the primary after the
//! failover refuses to drop the user pinned (RULES.md D3381).

use turborel_test_support::Scratch;
use turborel_test_support::tls::pki;

use crate::program::{Running, config, running};
use crate::replication::{connect, done_at, eventually, line, rows_at};

/// The node's settings each file gives before STORAGE.MAX_BYTES in the
/// order of their names, as SETTINGS shows them.
const OTHERS: [&str; 3] = ["BACKUP.TARGETS,dir:/backups,NODE", "MEMORY.LIMIT_BYTES,2147483648,NODE", "PLUGINS.REQUIRE_SIGNED,ON,NODE"];

/// What a member shows of the node's settings its file gives.
const SHOWN: &str = "SELECT SETTING_NAME, TRIM(SETTING_VALUE), TRIM(VALUE_SOURCE) FROM INFORMATION_SCHEMA.SETTINGS WHERE SETTING_NAME IN \
                     ('STORAGE.MAX_BYTES', 'MEMORY.LIMIT_BYTES', 'BACKUP.TARGETS', 'PLUGINS.REQUIRE_SIGNED', 'USERS.PINNED') \
                     ORDER BY SETTING_NAME";

/// USERS.PINNED as each file gives it and SETTINGS shows it, after
/// STORAGE.MAX_BYTES in the order of their names.
const PINNED: &str = "USERS.PINNED,SVC,NODE";

/// A room no test fills.
const ROOMY: u64 = 1_099_511_627_776;

/// Writes the configuration file of member `me`, STORAGE.MAX_BYTES at
/// `max`, and gives its path.
fn file(scratch: &Scratch, me: usize, max: u64) -> String {
    let path = scratch.path(&format!("node{me}.toml"));
    let text = format!(
        "[STORAGE]\nMAX_BYTES = {max}\n\n[MEMORY]\nLIMIT_BYTES = 2_147_483_648\n\n[BACKUP]\nTARGETS = 'dir:/backups'\n\n\
         [PLUGINS]\nREQUIRE_SIGNED = 'ON'\n\n[USERS]\nPINNED = 'SVC'\n"
    );
    std::fs::write(&path, text).unwrap();
    path.display().to_string()
}

/// What `node` shows its owner of its node's settings, as it should with
/// STORAGE.MAX_BYTES at `max`: the rows of `SHOWN`, and those expected.
fn shown(node: &Running, max: u64) -> (Vec<String>, Vec<String>) {
    let mut expected: Vec<String> = OTHERS.iter().map(|o| (*o).to_owned()).collect();
    expected.extend([format!("STORAGE.MAX_BYTES,{max},NODE"), PINNED.to_owned()]);
    let mut seen = Vec::new();
    eventually(|| {
        // BACKUP.TARGETS is the owner's to see (RULES.md D3520).
        seen = rows_at(node, "OWNER", SHOWN);
        seen == expected
    });
    (seen, expected)
}

/// The SQLSTATE an INSERT of `k` into T at `node` is refused with, none
/// if it is committed.
fn refused(node: &Running, k: u32) -> Option<String> {
    let mut c = connect(node, "X");
    let done = c.query(&format!("INSERT INTO T VALUES ({k})")).and_then(|_| c.query("COMMIT WORK"));
    let state = done.err().map(|e| e.sqlstate);
    drop(c.query("ROLLBACK WORK"));
    drop(c.terminate());
    state
}

/// The SQLSTATE `sql` run by the owner at `node` is refused with, none if
/// it is committed.
fn owners(node: &Running, sql: &str) -> Option<String> {
    let mut c = connect(node, "OWNER");
    let state = c.query(sql).and_then(|_| c.query("COMMIT WORK")).err().map(|e| e.sqlstate);
    drop(c.terminate());
    state
}

/// Member `me` of the group at `ports`, started from its file, of a group
/// made new by `--owner`.
fn member(scratch: &Scratch, (me, ports): (usize, &[u16]), pki: &turborel_test_support::tls::Pki, max: u64) -> Running {
    let mut words = line(scratch, (me, ports), pki);
    words.extend(["--config".to_owned(), file(scratch, me, max)]);
    let mut node = config(&words);
    node.owner = Some(turboreld::Owner { name: "OWNER".into(), password: Some("secret".into()) });
    running(node)
}

/// Stops `node`.
fn stop(node: Running) {
    let (_, stop, thread) = node;
    stop.send(()).unwrap();
    thread.join().unwrap().unwrap();
}

/// Verifies: [DESIGN] RULES.md D3320, D1483, D3381. Three members started from
/// configuration files, each giving STORAGE.MAX_BYTES, MEMORY.LIMIT_BYTES,
/// BACKUP.TARGETS, PLUGINS.REQUIRE_SIGNED and USERS.PINNED, show each
/// with its file's value and source NODE, the backups as the primary does.
/// The owner makes SVC, pinned once made (RULES.md D3384). Member 3,
/// restarted with a file whose limit leaves it no room, shows it as NODE
/// and has the primary refuse a change with SQLSTATE 53100. The primary
/// stopped, the next one, either backup, refuses as well, refuses the
/// owner's DROP USER of SVC with SQLSTATE 42T05, and both show
/// their files' values. The first, started again as a backup, shows its
/// own. Regression test (R-TEST-7). A backup deferred its file's settings
/// until it served as primary, so it showed STORAGE.MAX_BYTES 0 DEFAULT
/// and told the others it had unlimited room.
#[test]
fn every_member_takes_its_nodes_settings_from_its_file() {
    let scratch = Scratch::new("turboreld-node-settings");
    let pki = pki("turboreld-node-settings-pki");
    let ports = turborel_test_support::ports::ports(3);
    let mut nodes: Vec<Running> = (1..=3).map(|me| member(&scratch, (me, &ports), &pki, ROOMY)).collect();
    assert!(done_at(&nodes[0], "CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER NOT NULL UNIQUE)"), "the first serves");
    for (me, node) in nodes.iter().enumerate() {
        let (seen, expected) = shown(node, ROOMY);
        assert_eq!(seen, expected, "member {}", me + 1);
    }
    assert_eq!(refused(&nodes[0], 1), None, "every member has room");
    assert!(eventually(|| owners(&nodes[0], "CREATE USER SVC CERTIFICATE").is_none()), "made after the start, so pinned once made");

    stop(nodes.remove(2));
    nodes.push(member(&scratch, (3, &ports), &pki, 1));
    let (seen, expected) = shown(&nodes[2], 1);
    assert_eq!(seen, expected, "member 3 started again");
    assert!(eventually(|| refused(&nodes[0], 2).as_deref() == Some("53100")), "member 3 has no room");

    stop(nodes.remove(0));
    let role = |node: &Running| rows_at(node, "OWNER", "SELECT ROLE FROM INFORMATION_SCHEMA.REPLICAS WHERE IS_SELF = 'YES'");
    let is_primary = |node: &Running| role(node) == ["PRIMARY"];
    assert!(eventually(|| nodes.iter().any(is_primary)), "a backup serves the next view");
    let primary = nodes.iter().find(|n| is_primary(n)).unwrap();
    assert!(eventually(|| refused(primary, 3).as_deref() == Some("53100")), "refused after the failover");
    assert_eq!(owners(primary, "DROP USER SVC").as_deref(), Some("42T05"), "pinned after the failover");
    for (node, max) in nodes.iter().zip([ROOMY, 1]) {
        let (seen, expected) = shown(node, max);
        assert_eq!(seen, expected, "after the failover");
    }

    let again = member(&scratch, (1, &ports), &pki, ROOMY);
    let (seen, expected) = shown(&again, ROOMY);
    assert_eq!(seen, expected, "the first started again");
    assert!(eventually(|| role(&again) == ["BACKUP"]), "a backup");
    for node in nodes.into_iter().chain([again]) {
        stop(node);
    }
}
