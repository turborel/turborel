//! The first member of a new group, started alone, becomes ready though
//! its group can commit nothing until another member runs (RULES.md
//! D1619, D3450). An operator, or a test, starts the next member only once
//! the first is ready.

use std::sync::mpsc;
use std::time::Duration;

use turborel_test_support::Scratch;
use turborel_test_support::tls::pki;

use crate::program::{config, running};
use crate::replication::line;

/// How long a member is given to become ready.
const PATIENCE: Duration = Duration::from_secs(60);

/// Verifies: [DESIGN] RULES.md D1619, D3450. The first member of a group
/// of three is started alone, told the group is new by `--owner`, and
/// given a setting that its group logs. It serves at once, alone, and the
/// owner and the setting wait for a commit that needs another member. It
/// becomes ready all the same, each of several starts, and stops cleanly.
/// Regression test (R-TEST-7): the program began that work before its
/// server followed the memory limit, which changes the definitions too.
/// When the work took their turn first, the server waited behind a commit
/// that waited for a member never started, so the program never became
/// ready.
#[test]
fn the_first_member_alone_becomes_ready() {
    let pki = pki("turboreld-first-member-pki");
    for start in 0..5 {
        let scratch = Scratch::new(&format!("turboreld-first-member-{start}"));
        let ports = turborel_test_support::ports::ports(3);
        let mut first = line(&scratch, (1, &ports), &pki);
        first.extend(["--set".to_owned(), "LOCKS.TIMEOUT_MS=1234".to_owned()]);
        let mut node = config(&first);
        node.owner = Some(turboreld::Owner { name: "OWNER".into(), password: Some("secret".into()) });
        let (tell, told) = mpsc::channel();
        std::thread::spawn(move || drop(tell.send(running(node))));
        let Ok((_, stop, thread)) = told.recv_timeout(PATIENCE) else { panic!("start {start}: the first member never became ready") };
        stop.send(()).unwrap();
        thread.join().unwrap().unwrap();
    }
}
