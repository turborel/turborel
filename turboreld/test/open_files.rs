//! The limit of open files `turboreld` takes as it starts, by
//! SERVER.OPEN_FILES_LIMIT (RULES.md D3708). The program runs as a process
//! of its own, started under a soft limit a shell's `ulimit` lowers, so
//! the limit it takes is its own and not the tests'.

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

use turborel_test_support::Scratch;

/// The soft limit the program is started under, below any hard limit.
const LOW: u64 = 256;

/// The hard limit of open files of this process, which the program's
/// inherits.
fn hard() -> u64 {
    let out = Command::new("sh").args(["-c", "ulimit -Hn"]).output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().parse().unwrap()
}

/// The `open_files` line of the log of `turboreld` started under a soft
/// limit of `LOW` with SERVER.OPEN_FILES_LIMIT `asked`, once it listens
/// and is stopped.
fn told(asked: &str, scratch: &Scratch) -> String {
    let log = scratch.path(&format!("log-{asked}"));
    let mut child = Command::new("sh")
        .args(["-c", "ulimit -Sn \"$0\" && exec \"$@\"", &LOW.to_string(), env!("CARGO_BIN_EXE_turboreld")])
        .args(["--memory", "--set", "SERVER.PORT=0", "--log", &log.display().to_string()])
        .args(["--set", &format!("SERVER.OPEN_FILES_LIMIT={asked}")])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = BufReader::new(child.stderr.take().unwrap()).lines().map(Result::unwrap);
    assert!(said.any(|l| l.starts_with("turboreld: listening at ")), "it listens");
    assert!(Command::new("kill").args(["-TERM", &child.id().to_string()]).status().unwrap().success());
    assert!(child.wait().unwrap().success());
    drop(said);
    let text = std::fs::read_to_string(&log).unwrap();
    text.lines().find(|l| l.contains(r#""event":"open_files""#)).unwrap_or_else(|| panic!("no open_files in {text}")).to_owned()
}

/// Verifies: [DESIGN] RULES.md D3708. Started under a soft limit of 256,
/// the program raises it to its hard limit by default, keeps it with KEEP,
/// and sets it to a number given, each told as information. A number past
/// the hard limit, which takes privilege, is a warning that says why, and
/// the hard limit is taken. The program starts all the same.
#[test]
fn the_program_takes_the_limit_of_open_files_asked() {
    let scratch = Scratch::new("program-open-files");
    let hard = hard();
    assert!(hard > LOW, "a hard limit above {LOW}: {hard}");
    let info = |asked: &str, soft: u64| format!(r#""level":"info","event":"open_files","asked":"{asked}","soft":{soft},"hard":{hard}}}"#);
    assert!(told("HARD", &scratch).ends_with(&info("HARD", hard)), "{}", told("HARD", &scratch));
    assert!(told("KEEP", &scratch).ends_with(&info("KEEP", LOW)));
    assert!(told("300", &scratch).ends_with(&info("300", 300)));
    let past = (hard + 1).to_string();
    let line = told(&past, &scratch);
    let root = Command::new("id").arg("-u").output().unwrap().stdout == b"0\n";
    if root {
        assert!(line.contains(&format!(r#""soft":{past},"hard":{past}"#)), "{line}");
    } else {
        let warned =
            format!(r#""level":"warning","event":"open_files","asked":"{past}","soft":{hard},"hard":{hard},"message":"the system refused"#);
        assert!(line.contains(&warned), "{line}");
    }
}
