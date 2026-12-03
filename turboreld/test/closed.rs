//! The program lets go of its database and its log as it returns.

use turborel_test_support::Scratch;

use crate::program::{config, running};

/// Verifies: [DESIGN] RULES.md D2766, D40. Once `turboreld::run` returns,
/// its log holds every line told before, `stopping` among them, and the
/// process holds no file open at the log's path, as its database and its
/// sink are gone. It is a regression test. The server's databases held its
/// opener, which held what SIGHUP takes again, which held the databases.
/// So the database and its sink were never dropped, the log stayed open,
/// and its writer wrote the last lines in its own time, after the program
/// had returned. This test then failed, and `sighup_opens_the_log_again`
/// failed at times, reading the log before `stopping` was written.
#[test]
fn the_program_closes_its_log_as_it_returns() {
    let scratch = Scratch::new("program-closed");
    let log = scratch.path("log");
    let line = ["--memory", "--set", "SERVER.PORT=0", "--log", &log.display().to_string()];
    let (_, stop, thread) = running(config(&line.map(str::to_owned)));
    stop.send(()).unwrap();
    thread.join().unwrap().unwrap();
    let log = std::fs::canonicalize(&log).unwrap();
    let mut open = std::fs::read_dir("/proc/self/fd").unwrap().filter_map(|fd| std::fs::read_link(fd.unwrap().path()).ok());
    assert!(open.all(|file| file != log), "the log is closed as the program returns");
    let told = std::fs::read_to_string(&log).unwrap();
    assert!(told.contains(r#""event":"stopping","connections":0"#), "{told}");
}
