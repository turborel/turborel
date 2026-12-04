//! The outcome of an owner recovery, kept by the member that staged it
//! and shown in INFORMATION_SCHEMA.OWNER_RECOVERY (RULES.md D3270 to
//! D3276). A group of three is stopped and `user recover` staged on the
//! first member. Started alone, so no primary logs it, the member shows
//! ASKED, and again once started again. With the second started the group
//! logs the new password and the member shows RECOVERED, with when it was
//! staged and ended and the log's position, and again once started again.
//! A second recovery whose noted password the owner changes first, while
//! the member is down, shows SUPERSEDED, across a restart too. A holder of
//! MONITOR reads it, and a user of no such role sees no row.

use turborel_test_support::Scratch;
use turborel_test_support::tls::pki;

use crate::program::{Running, config, running};
use crate::recovered::{lines, new_group, recover, signs_in, stopped};
use crate::replication::{connect, eventually, rows_at};

/// The outcome's state at `node`, as `user` reads it, if each of its
/// times is known, its position too if it was recovered.
const WHOLE: &str = "SELECT STATE FROM INFORMATION_SCHEMA.OWNER_RECOVERY \
     WHERE STAGED_AT IS NOT NULL AND (STATE IN ('STAGED', 'ASKED') AND ENDED_AT IS NULL AND RECOVERED_LSN IS NULL \
     OR STATE = 'RECOVERED' AND ENDED_AT IS NOT NULL AND RECOVERED_LSN IS NOT NULL \
     OR STATE = 'SUPERSEDED' AND ENDED_AT IS NOT NULL AND RECOVERED_LSN IS NULL)";
/// When the outcome ended, and at what position.
const ENDED: &str = "SELECT ENDED_AT, RECOVERED_LSN FROM INFORMATION_SCHEMA.OWNER_RECOVERY";

/// The outcome's state at `node`, as MON, a holder of MONITOR, reads it.
fn state(node: &Running) -> Vec<String> {
    rows_at(node, "MON", WHOLE)
}

/// Runs `sql` at `node` as the owner, and says whether it was done.
fn owner_did(node: &Running, sql: &str) -> bool {
    let mut c = connect(node, "OWNER");
    let outcome = c.query(sql).is_ok();
    drop(c.terminate());
    outcome
}

/// The node of `line` started again after `node` stops.
fn restarted(node: Running, line: &[String]) -> Running {
    stopped(node);
    running(config(line))
}

/// Verifies: [EXTENSION] RULES.md D3270, D3271, D3272, D3273, D3274,
/// D3275. The outcome of the latest owner recovery is kept by its member
/// across restarts and read by a holder of MONITOR, ASKED while no primary
/// logs it, RECOVERED once the group does, and SUPERSEDED when the owner
/// changed the noted password first. Another member shows no row, and a
/// user holding no such role sees none.
#[test]
fn a_recovery_outcome_is_kept_and_shown() {
    let scratch = Scratch::new("turboreld-recovery-outcome");
    let pki = pki("turboreld-recovery-outcome-pki");
    let lines = lines(&scratch, &pki);
    let nodes = new_group(&lines);
    for sql in ["CREATE USER MON WITH PASSWORD 'm'", "GRANT MONITOR TO MON", "CREATE USER PLAIN WITH PASSWORD 'p'"] {
        assert!(eventually(|| owner_did(&nodes[0], sql)), "{sql}");
    }
    let monitors = || rows_at(&nodes[1], "MON", "SELECT COUNT(*) FROM INFORMATION_SCHEMA.REPLICAS") == ["3"];
    assert!(eventually(monitors), "MON monitors the second member");
    assert!(state(&nodes[1]).is_empty(), "no recovery yet");
    nodes.into_iter().for_each(stopped);

    recover(&lines[0], "renewed").unwrap();
    let first = running(config(&lines[0]));
    assert!(eventually(|| state(&first) == ["ASKED"]), "asked, with no primary to log it");
    let first = restarted(first, &lines[0]);
    assert!(eventually(|| state(&first) == ["ASKED"]), "asked across a restart");
    let second = running(config(&lines[1]));
    assert!(eventually(|| state(&first) == ["RECOVERED"]), "recovered once logged");
    assert!(signs_in(&first, "renewed"));
    assert!(rows_at(&first, "PLAIN", ENDED).is_empty(), "no row for a user of no such role");
    assert!(rows_at(&second, "MON", ENDED).is_empty(), "no row on another member");
    let ended = rows_at(&first, "MON", ENDED);
    let first = restarted(first, &lines[0]);
    assert!(eventually(|| state(&first) == ["RECOVERED"]), "recovered across a restart");
    assert_eq!(rows_at(&first, "MON", ENDED), ended, "the same outcome");

    // The first notes the owner's password and is stopped; the owner then
    // changes it, so the group never logs the one staged.
    stopped(first);
    stopped(second);
    recover(&lines[0], "lost again").unwrap();
    let first = running(config(&lines[0]));
    assert!(eventually(|| state(&first) == ["ASKED"]), "the password noted");
    stopped(first);
    let second = running(config(&lines[1]));
    let third = running(config(&lines[2]));
    let changed = eventually(|| [&second, &third].iter().any(|n| owner_did(n, r#"ALTER USER "OWNER" PASSWORD 'changed'"#)));
    assert!(changed, "the owner changes its password first");
    let first = running(config(&lines[0]));
    assert!(eventually(|| state(&first) == ["SUPERSEDED"]), "superseded");
    let first = restarted(first, &lines[0]);
    assert!(eventually(|| state(&first) == ["SUPERSEDED"]), "superseded across a restart");
    assert!(eventually(|| signs_in(&first, "changed")) && !signs_in(&first, "lost again"));
    [first, second, third].into_iter().for_each(stopped);
}
