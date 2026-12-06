//! Unit tests of how `turboreld` opens a database served beside its
//! default as a replica (RULES.md R-TEST-1, R-TEST-2). They reach the
//! opener's private state, the node of each database it opened.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use turborel::value::Value;
use turborel_test_support::Scratch;

use super::*;
use crate::{Command, parse};

/// How long a node is given to serve, or a call to answer, before the test
/// fails. It only turns a hang into a failure (R-TEST-5).
const PATIENCE: Duration = Duration::from_secs(30);

/// How many of `once_serving`'s looks the test lets pass before it changes
/// the definitions. A look that found its replica serving would have begun
/// the work by then, had the work been started as the database opened.
const LOOKS: u32 = 3;

/// The time between the member's ticks, its TICK_MS, at which
/// `once_serving` looks.
const SERVING_POLL: Duration = Duration::from_millis(50);

/// The node's settings of member 1 of a group of three at `ports`, the
/// links in the clear, written as `dir`'s configuration file.
fn own_file(dir: &Path, ports: &[u16]) {
    std::fs::create_dir_all(dir).unwrap();
    let members: Vec<String> = ports.iter().enumerate().map(|(n, p)| format!("{}=127.0.0.1:{p}", n.saturating_add(1))).collect();
    let text = format!("[REPLICATION]\nREPLICA = 1\nMEMBERS = '{}'\nTLS = 'OFF'\nTICK_MS = 50\n", members.join(","));
    std::fs::write(dir.join(OWN_CONFIG), text).unwrap();
}

/// `call` begun on a thread of its own, its answer to be heard.
fn begun<T: Send + 'static>(call: impl FnOnce() -> T + Send + 'static) -> mpsc::Receiver<T> {
    let (tell, told) = mpsc::channel();
    std::thread::spawn(move || drop(tell.send(call())));
    told
}

/// What `call` gives, on a thread of its own, within `PATIENCE`; none if it
/// does not answer by then.
fn within<T: Send + 'static>(call: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    begun(call).recv_timeout(PATIENCE).ok()
}

/// Verifies: [DESIGN] RULES.md D1619, D1551, D57. A replica's database
/// opened beside the default, of a new group given `--owner`, serves as
/// primary of view 0 at once, though no other member runs. The opener
/// begins no work on it then, so the definitions stay free for the server
/// to make its share of it, which would otherwise wait behind the owner
/// waiting for the group to commit, and the server take no connection.
/// That work begins once the server says it serves the database. It then
/// holds the turn waiting for a commit the group never gives, and a change
/// begun behind it waits too. A close of the database stops the node, so
/// both end, and the close returns. A regression test of the hang where
/// the owner took the definitions' turn first (R-TEST-7). It fails
/// without the fix.
#[test]
fn a_replica_served_begins_its_work_once_the_server_serves_it() {
    let scratch = Scratch::new("turboreld-served-settling");
    let dir = scratch.path("sales");
    let ports = turborel_test_support::ports::ports(3);
    // Member 1 listens at its own, and the others' stay held, never
    // answering, until the end (RULES.md D3230).
    turborel_test_support::ports::release(ports[0]);
    own_file(&dir, &ports);
    let runtime = turborel_server::runtime::runtime(None).unwrap();
    let Command::Serve(mut config) = parse(&["--memory".to_owned()]).unwrap() else { panic!("not a server") };
    config.owner = Some(Owner { name: "OWNER".into(), password: Some("secret".into()) });
    let opening = Arc::new(Opening::new(&config, runtime.handle().clone(), &Retaken::default()));
    let db = opening.open("SALES", &dir.display().to_string()).unwrap().database;
    let serving = || opening.nodes.lock().unwrap().get("SALES").is_some_and(|n| n.driver().serving().is_some());
    let began = Instant::now();
    while !serving() && began.elapsed() < PATIENCE {
        std::thread::sleep(SERVING_POLL);
    }
    assert!(serving(), "a new group's first member serves alone");
    std::thread::sleep(SERVING_POLL.saturating_mul(LOOKS));
    let changing = db.clone();
    let changed = within(move || changing.set_setting_default("LOCKS.WAIT", &Value::Char("ON".into())));
    opening.served("SALES", &db);
    std::thread::sleep(SERVING_POLL.saturating_mul(LOOKS));
    let behind = db.clone();
    let waiting = begun(move || behind.set_setting_default("LOCKS.WAIT", &Value::Char("OFF".into())));
    // Closed before anything is asserted, so a work begun too soon is
    // ended too, and the runtime it waits on can stop.
    let (closing, closed) = (Arc::clone(&opening), db.clone());
    let closed = within(move || closing.close("SALES", &closed));
    assert!(changed.is_some_and(|c| c.is_ok()), "the definitions are free until the server serves it");
    assert!(closed.is_some_and(|c| c.is_ok()), "a close ends the work waiting for the group");
    assert!(waiting.recv_timeout(PATIENCE).is_ok(), "a change behind the work ends with it");
    ports.iter().skip(1).for_each(|p| turborel_test_support::ports::release(*p));
}
