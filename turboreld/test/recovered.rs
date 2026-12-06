//! An owner's lost password recovered on a replica group (RULES.md D2910 to
//! D2913). Three `turboreld`s make a group. Its owner's password is
//! lost. With the group stopped, `user recover` on the first member's
//! directory stages a new one, and the members started again agree on it
//! through the group's log, members restarted meanwhile and a member left
//! down rejoining after, with no row lost.

use std::io::Cursor;

use turborel_client::connection;
use turborel_client::scram::Scram;
use turborel_test_support::Scratch;
use turborel_test_support::tls::pki;
use turboreld::{Command, UserCommand};

use crate::program::{Running, config, running};
use crate::replication::{done_at, done_at_once, eventually, line, past_reopen, rows_at};

/// Settings each member is given beside its group's: SCRAM-SHA-256 over
/// loopback TCP, so a test signs in by password, and verifiers quick to
/// make.
pub(crate) const PASSWORD_SETTINGS: [&str; 4] = ["--set", "SERVER.SCRAM_WITHOUT_TLS=ON", "--set", "SERVER.PASSWORD_ITERATIONS=10000"];

/// Whether the owner signs in at `running` by `password`, once its
/// database is not being opened again, as a refusal then says nothing of
/// the password.
pub(crate) fn signs_in(running: &Running, password: &str) -> bool {
    let at: std::net::SocketAddr = running.0[0].parse().unwrap();
    let signed = past_reopen(|| connection::connect(at, "OWNER", &mut Scram::new(password).in_the_clear()));
    signed.is_ok_and(|c| c.terminate().is_ok())
}

/// Stops `running` and waits for its program to end well.
pub(crate) fn stopped(running: Running) {
    let (_, stop, thread) = running;
    stop.send(()).unwrap();
    thread.join().unwrap().unwrap();
}

/// The command lines of a group of three under `scratch`, each with
/// `PASSWORD_SETTINGS`.
pub(crate) fn lines(scratch: &Scratch, pki: &turborel_test_support::tls::Pki) -> Vec<Vec<String>> {
    let ports = turborel_test_support::ports::ports(3);
    (1..=3)
        .map(|me| {
            let mut line = line(scratch, (me, &ports), pki);
            line.extend(PASSWORD_SETTINGS.iter().map(|w| (*w).to_owned()));
            line
        })
        .collect()
}

/// The group of `lines` started new, its owner OWNER of the password
/// `secret`, holding the rows 1 and 2 of X.T.
pub(crate) fn new_group(lines: &[Vec<String>]) -> Vec<Running> {
    let with_owner = |l: &Vec<String>| {
        let mut node = config(l);
        node.owner = Some(turboreld::Owner { name: "OWNER".into(), password: Some("secret".into()) });
        running(node)
    };
    let nodes: Vec<Running> = lines.iter().map(with_owner).collect();
    assert!(done_at(&nodes[0], "CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER NOT NULL UNIQUE)"));
    assert!(done_at(&nodes[0], "INSERT INTO T VALUES (1), (2)"));
    assert!(done_at(&nodes[0], "COMMIT WORK"));
    for node in &nodes {
        assert!(eventually(|| rows_at(node, "X", "SELECT K FROM T ORDER BY K") == ["1", "2"]));
        assert!(eventually(|| signs_in(node, "secret")), "the owner signs in at every member");
    }
    nodes
}

/// Runs `user recover` on the directory of the member of `line`, the new
/// password `typed`, and gives what it said or why it failed.
pub(crate) fn recover(line: &[String], typed: &str) -> Result<String, String> {
    let mut offline = line.to_vec();
    offline.extend(["user".to_owned(), "recover".to_owned()]);
    let Command::User(config, UserCommand::Recover) = turboreld::parse(&offline).unwrap() else { panic!("user recover") };
    let mut out = Vec::new();
    turboreld::run_user(&config, &UserCommand::Recover, (&mut Cursor::new(format!("{typed}\n")), &mut out))?;
    Ok(String::from_utf8(out).unwrap())
}

/// Verifies: [DESIGN] RULES.md D2910, D2911, D2912, D2913. A group of three
/// whose owner's password is lost gets a new one with every member
/// agreeing. With the group stopped, the third member first, `user
/// recover` on the first member's directory stages the new password, and
/// is refused while that member's server holds the directory. The first
/// two are started again, and each is stopped and started again while the
/// recovery may be under way. The group logs the new password once, told
/// as `owner_recovered`, and the request is removed. The owner signs in by
/// it at both, and no more by the old one. The third, down all along,
/// rejoins and takes it from the log, and every member holds every row.
#[test]
fn a_group_recovers_its_owners_lost_password() {
    let scratch = Scratch::new("turboreld-owner-recovery");
    let pki = pki("turboreld-owner-recovery-pki");
    let lines = lines(&scratch, &pki);
    let mut nodes = new_group(&lines);
    let held = recover(&lines[0], "renewed").unwrap_err();
    assert!(held.contains("a server holds it"), "{held}");
    let third = nodes.pop().unwrap();
    stopped(third);
    nodes.into_iter().for_each(stopped);

    let said = recover(&lines[0], "renewed").unwrap();
    assert!(said.contains("staged"), "{said}");
    assert!(scratch.path("node1").join("owner-recovery").exists());
    let first = running(config(&lines[0]));
    let second = running(config(&lines[1]));
    // Restarted while the recovery may be under way, each in turn.
    stopped(second);
    let second = running(config(&lines[1]));
    stopped(first);
    let first = running(config(&lines[0]));
    for node in [&first, &second] {
        assert!(eventually(|| signs_in(node, "renewed")), "the new password at every member up");
        assert!(!signs_in(node, "secret"), "the old one no more");
    }
    assert!(eventually(|| !scratch.path("node1").join("owner-recovery").exists()), "the request removed");
    // Told after the request is removed, and written by the log's own
    // thread in its time.
    let recovered = || std::fs::read_to_string(scratch.path("node1.log")).unwrap().matches(r#""change":"owner_recovered""#).count();
    assert!(eventually(|| recovered() > 0), "owner_recovered told");
    assert_eq!(recovered(), 1, "told once");
    let inserted = eventually(|| [&first, &second].iter().any(|n| done_at_once(n, "INSERT INTO T VALUES (3)")));
    assert!(inserted, "the group takes changes after");

    let third = running(config(&lines[2]));
    assert!(eventually(|| signs_in(&third, "renewed")), "the stale member takes the new password from the log");
    assert!(!signs_in(&third, "secret"));
    for node in [&first, &second, &third] {
        assert!(eventually(|| rows_at(node, "X", "SELECT K FROM T ORDER BY K") == ["1", "2", "3"]), "no row lost");
    }
    [first, second, third].into_iter().for_each(stopped);
}

/// Verifies: [DESIGN] RULES.md D2910. `user recover` on a database of no
/// group gives the owner its new password at once, and is refused for a
/// database with no owner. On a member that never ran it is refused, as
/// its directory holds no journal of the group.
#[test]
fn user_recover_alone_and_on_no_member() {
    let scratch = Scratch::new("turboreld-owner-recovery-alone");
    let dir = scratch.path("db");
    let base = vec!["--dir".to_owned(), dir.display().to_string(), "--set".to_owned(), "SERVER.PASSWORD_ITERATIONS=10000".to_owned()];
    let none = recover(&base, "first").unwrap_err();
    assert!(none.contains("no owner"), "{none}");
    let mut add = base.clone();
    add.extend(["user", "add", "ann", "--owner"].map(str::to_owned));
    let Command::User(config_of, command) = turboreld::parse(&add).unwrap() else { panic!("user add") };
    turboreld::run_user(&config_of, &command, (&mut Cursor::new("old\n"), &mut Vec::new())).unwrap();
    assert_eq!(recover(&base, "new").unwrap(), "user ANN, the owner, has a new password\n");

    let pki = pki("turboreld-owner-recovery-alone-pki");
    let never = line(&scratch, (1, &[1, 2, 3]), &pki);
    let refused = recover(&never, "new").unwrap_err();
    assert!(refused.contains("holds no member's journal"), "{refused}");
}
