//! A member taken out of its replica group as a new group of one, and the
//! group grown again from it (RULES.md D2914 to D2916). Three `turboreld`s
//! make a group and are stopped. `alone` on the first member's directory
//! has it start as a group of one, which keeps the rows, takes changes,
//! and grows back to three by ALTER DATABASE REPLICATION MEMBERS and the
//! usual join. A member of the old group started again takes no part.

use turborel_test_support::Scratch;
use turborel_test_support::tls::pki;
use turboreld::Command;

use crate::program::{Running, config, running};
use crate::recovered::{PASSWORD_SETTINGS, new_group, stopped};
use crate::replication::{connect, done_at, done_at_once, eventually, member_line, rows_at};

// Each member's port is held until its node is about to listen there
// (RULES.md D3230).
use turborel_test_support::ports::ports;

/// The command line of member `me` of the group of `members` under
/// `scratch`, with `PASSWORD_SETTINGS`, as `new_group` signs in by password.
fn member(scratch: &Scratch, (me, members): (usize, &[(usize, u16)]), pki: &turborel_test_support::tls::Pki) -> Vec<String> {
    let mut line = member_line(scratch, (me, members), pki);
    line.extend(PASSWORD_SETTINGS.iter().map(|w| (*w).to_owned()));
    line
}

/// Runs `alone` on the directory of the member of `line`, and gives what
/// it said or why it failed.
fn alone(line: &[String]) -> Result<String, String> {
    let mut offline = line.to_vec();
    offline.push("alone".to_owned());
    let Command::Alone(config) = turboreld::parse(&offline).unwrap() else { panic!("alone") };
    let mut out = Vec::new();
    turboreld::run_alone(&config, &mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

/// The members `running` shows, each its number, whether it is itself and
/// its role.
fn members_of(running: &Running) -> Vec<String> {
    rows_at(running, "OWNER", "SELECT MEMBER, IS_SELF, ROLE FROM INFORMATION_SCHEMA.REPLICAS ORDER BY MEMBER")
}

/// Runs `sql` at `running` as the owner, and says whether it was done.
fn owner_did(running: &Running, sql: &str) -> bool {
    let mut c = connect(running, "OWNER");
    let outcome = c.query(sql).is_ok();
    drop(c.terminate());
    outcome
}

/// Runs `sql`, a change of members, at `running` as the owner, and says
/// whether it was done or answered as a connection lost, its outcome
/// unknown (SQLSTATE 08006, RULES.md D2938), so it is not asked again.
fn owner_changed(running: &Running, sql: &str) -> bool {
    let mut c = connect(running, "OWNER");
    let ran = c.query(sql);
    drop(c.terminate());
    ran.is_ok() || ran.is_err_and(|failure| failure.sqlstate == "08006")
}

/// Verifies: [DESIGN] RULES.md D2914, D2915, D2916, D2917. A member of a group of
/// three, stopped with the group, is taken out by `alone`, refused while
/// its server holds the directory. Started with REPLICATION.MEMBERS naming
/// it alone, it serves as a new group of one, told as `taken_out`, the
/// request removed, holding every row, and takes changes. A member of the
/// old group started again over its directory never serves. The group of
/// one grows to two and then three by ALTER DATABASE REPLICATION MEMBERS,
/// each new member, numbered past every number the old group gave,
/// joining over an empty directory as any new member does, and every
/// member then holds every row and the changes after.
#[test]
fn a_member_taken_out_grows_back_to_three() {
    let scratch = Scratch::new("turboreld-taken-out");
    let pki = pki("turboreld-taken-out-pki");
    let ports = ports(5);
    let old: Vec<(usize, u16)> = (1..=3).map(|n| (n, ports[n - 1])).collect();
    let lines: Vec<Vec<String>> = (1..=3).map(|me| member(&scratch, (me, &old), &pki)).collect();
    let nodes = new_group(&lines);
    let held = alone(&lines[0]).unwrap_err();
    assert!(held.contains("a server holds it"), "{held}");
    nodes.into_iter().for_each(stopped);

    assert!(alone(&lines[0]).unwrap().contains("group of one"));
    let one = [(1, ports[0])];
    let first = running(config(&member(&scratch, (1, &one), &pki)));
    assert!(eventually(|| done_at_once(&first, "INSERT INTO T VALUES (3)")), "the group of one takes changes");
    assert_eq!(rows_at(&first, "X", "SELECT K FROM T ORDER BY K"), ["1", "2", "3"]);
    assert_eq!(members_of(&first), ["1,YES,PRIMARY"]);
    assert!(eventually(|| !scratch.path("node1").join("alone").exists()), "the request removed");
    // Told after the request is removed.
    let told = || std::fs::read_to_string(scratch.path("node1.log")).unwrap().contains(r#""change":"taken_out","epoch":"#);
    assert!(eventually(told), "taken_out told");

    // A member of the old group, started again alone of its group, finds no
    // quorum, as the member taken out links no member of the old group.
    let stale = running(config(&lines[1]));
    assert!(done_at_once(&first, "INSERT INTO T VALUES (4)"));
    assert!(!done_at_once(&stale, "INSERT INTO T VALUES (9)"), "the old group serves nothing");
    stopped(stale);

    let two = [(1, ports[0]), (4, ports[3])];
    let members = |m: &[(usize, u16)]| m.iter().map(|(n, p)| format!("{n}=localhost:{p}")).collect::<Vec<_>>().join(",");
    assert!(owner_did(&first, "COMMIT"));
    assert!(owner_changed(&first, &format!("ALTER DATABASE REPLICATION MEMBERS '{}'", members(&two))));
    let fourth = running(config(&member(&scratch, (4, &two), &pki)));
    assert!(eventually(|| rows_at(&fourth, "X", "SELECT K FROM T ORDER BY K") == ["1", "2", "3", "4"]), "the fourth joins");
    let three = [(1, ports[0]), (4, ports[3]), (5, ports[4])];
    assert!(eventually(|| owner_changed(&first, &format!("ALTER DATABASE REPLICATION MEMBERS '{}'", members(&three)))));
    let fifth = running(config(&member(&scratch, (5, &three), &pki)));
    assert!(done_at(&first, "INSERT INTO T VALUES (5)"));
    assert!(done_at(&first, "COMMIT WORK"));
    for node in [&first, &fourth, &fifth] {
        let all = ["1", "2", "3", "4", "5"];
        assert!(eventually(|| rows_at(node, "X", "SELECT K FROM T ORDER BY K") == all), "every member holds every row");
    }
    assert!(eventually(|| members_of(&first) == ["1,YES,PRIMARY", "4,NO,BACKUP", "5,NO,BACKUP"]));
    [first, fourth, fifth].into_iter().for_each(stopped);
}

/// Verifies: [DESIGN] RULES.md D2914. `alone` is refused on a database of no
/// group, and on a member's directory that holds no journal, as of a member
/// that never ran.
#[test]
fn alone_is_refused_but_on_a_member_that_ran() {
    let scratch = Scratch::new("turboreld-alone-refused");
    let lone = vec!["--dir".to_owned(), scratch.path("db").display().to_string()];
    let refused = alone(&lone).unwrap_err();
    assert!(refused.contains("REPLICATION.REPLICA names none"), "{refused}");
    let pki = pki("turboreld-alone-refused-pki");
    let never = member(&scratch, (1, &[(1, 1), (2, 2)]), &pki);
    let refused = alone(&never).unwrap_err();
    assert!(refused.contains("holds no member's journal"), "{refused}");
}
