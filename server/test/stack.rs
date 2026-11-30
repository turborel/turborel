//! The deepest statements Turborel's limits allow, run on the threads
//! statements run on (RULES.md D1472, R-CF-6). Each case of
//! `turborel_test_support::stack` is run on a blocking thread of the
//! server's runtime, where a connection's statements run, and on a thread
//! of the database's own builder, as the executor's workers and jobs are
//! made. Each ends as its case says, refused cleanly past its limit, and
//! none overflows its stack.

use turborel_server::runtime::runtime;
use turborel_test_support::stack::{made, names, run};

/// Verifies: [DESIGN] RULES.md D1472, R-CF-6. Every one of the deepest
/// statements the limits allow runs within the stack every thread is
/// given, on the server's blocking threads and on the database's own,
/// and the statement just past each limit is refused, never a stack
/// overflow.
#[test]
fn the_deepest_statements_run_on_the_stack_every_thread_has() {
    let served = runtime(Some(1)).unwrap();
    for name in names() {
        let deep = made(name);
        let ran = served.block_on(served.spawn_blocking(move || (run(&deep), deep))).unwrap();
        assert_eq!(ran.0, Ok(()), "{name}, on a blocking thread of the server");
        let deep = ran.1;
        let own = turborel::threads::builder("stack-case".to_owned()).spawn(move || run(&deep)).unwrap().join().unwrap();
        assert_eq!(own, Ok(()), "{name}, on a thread of the database's builder");
    }
}
