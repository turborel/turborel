//! The deepest statements Turborel's limits allow, run on the threads
//! statements run on (RULES.md D1472, R-CF-6). Each case of
//! `turborel_test_support::stack` is run on a blocking thread of the
//! server's runtime, where a connection's statements run, and on a thread
//! of the database's own builder, as the executor's workers and jobs are
//! made. Each ends as its case says, refused cleanly past its limit, and
//! none overflows its stack. A stack overflow ends a process, so each case
//! runs in a process of its own, this test binary run again for that case
//! alone, and a case that overflows fails the test that started it.

use std::env;
use std::process::Command;

use turborel_server::runtime::runtime;
use turborel_test_support::stack::{made, names, run};

/// The environment variable that names the case a process runs alone.
const CASE: &str = "TURBOREL_STACK_CASE";
/// The test that runs the case `CASE` names.
const ALONE: &str = "stack::the_case_named_by_the_environment_runs";

/// Verifies: [DESIGN] RULES.md D1472, R-CF-6. Every one of the deepest
/// statements the limits allow runs within the stack every thread is
/// given, on the server's blocking threads and on the database's own,
/// and the statement just past each limit is refused, never a stack
/// overflow. Each case runs in a process of its own, so one that
/// overflows fails this test by name rather than ending the binary.
#[test]
fn the_deepest_statements_run_on_the_stack_every_thread_has() {
    let me = env::current_exe().unwrap();
    for name in names() {
        let ran = Command::new(&me).args(["--exact", ALONE, "--test-threads=1"]).env(CASE, name).output().unwrap();
        let told = String::from_utf8_lossy(&ran.stderr);
        assert!(ran.status.success(), "{name} failed or overflowed its stack: {}", told.trim());
    }
}

/// Verifies: [DESIGN] RULES.md D1472. The case `CASE` names, in a process
/// `the_deepest_statements_run_on_the_stack_every_thread_has` starts, runs
/// on a blocking thread of the server and on a thread of the database's
/// builder and ends as it says. Run without `CASE`, it runs none.
#[test]
fn the_case_named_by_the_environment_runs() {
    let Ok(name) = env::var(CASE) else { return };
    let deep = made(&name);
    let served = runtime(Some(1)).unwrap();
    let ran = served.block_on(served.spawn_blocking(move || (run(&deep), deep))).unwrap();
    assert_eq!(ran.0, Ok(()), "{name}, on a blocking thread of the server");
    let deep = ran.1;
    let own = turborel::threads::builder("stack-case".to_owned()).spawn(move || run(&deep)).unwrap().join().unwrap();
    assert_eq!(own, Ok(()), "{name}, on a thread of the database's builder");
}
