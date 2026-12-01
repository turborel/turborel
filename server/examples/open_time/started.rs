//! `turboreld` started on the database and timed to the first connection
//! it accepts. Each start is timed from just before the program is
//! started. Its diagnostics, lines of JSON on its standard error, are read
//! as they come, so the first line, the event of its database opened and
//! the line of where it listens are timed too. Meanwhile a client tries to
//! connect and log in over loopback TCP, again at once whenever it is
//! refused, so the last phase ends at the first login the server accepts.
//! The server is then told to stop by SIGTERM, which closes the database
//! cleanly, so the next start opens it in place again.

use std::io::{BufRead, BufReader};
use std::net::{SocketAddr, TcpListener};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use turborel_client::connection::{self, Trust};

use super::benches::harness::{Bench, Case, note};
use super::counted::ms;

/// The longest a start is waited for before the run is given up.
const PATIENCE: Duration = Duration::from_secs(600);
/// The wait between a refused connection and the next try.
const RETRY: Duration = Duration::from_millis(1);
/// The phases of a start, each timed from its beginning.
const PHASES: [&str; 4] = ["first diagnostic line", "database opened", "listening", "first login accepted"];

/// Lets go of the page cache's copies of the files under `dir`, so a start
/// reads them from the device. It asks `dd` to drop each file's cache, as
/// std has no call for it. Where `dd` cannot, the cache is kept.
pub fn uncache(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.is_dir() {
            uncache(&path);
        } else {
            let input = format!("if={}", path.display());
            let _ = Command::new("dd").args([input.as_str(), "iflag=nocache", "count=0", "status=none"]).status();
        }
    }
}

/// A port of loopback no one listens at now.
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// One start of `server` on `dir`, at `port`: when each phase ended, and
/// whether the database was reopened in place, then the time its stop took.
fn start(server: &Path, dir: &Path, port: u16) -> ([Duration; 4], bool, Duration) {
    let began = Instant::now();
    let mut child = Command::new(server)
        .args(["--dir", &dir.display().to_string(), "--set", "SERVER.TRUST_LOCAL=ON", "--set", &format!("SERVER.PORT={port}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (tell, heard) = mpsc::channel();
    let stderr = child.stderr.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if tell.send((began.elapsed(), line)).is_err() {
                break;
            }
        }
    });
    let address: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let accepted = loop {
        if connection::connect(address, "OT", &mut Trust).is_ok() {
            break began.elapsed();
        }
        assert!(began.elapsed() < PATIENCE && child.try_wait().unwrap().is_none(), "turboreld did not start on {}", dir.display());
        std::thread::sleep(RETRY);
    };
    let stopping = Instant::now();
    Command::new("kill").args(["-TERM", &child.id().to_string()]).status().unwrap();
    assert!(child.wait().unwrap().success(), "turboreld did not stop cleanly");
    let stopped = stopping.elapsed();
    let (mut phases, mut reopened) = ([Duration::ZERO, Duration::ZERO, Duration::ZERO, accepted], false);
    for (n, (at, line)) in heard.try_iter().enumerate() {
        if n == 0 {
            phases[0] = at;
        }
        if line.contains(r#""event":"opened""#) {
            phases[1] = at;
            reopened = line.contains(r#""how":"reopened""#);
        }
        if line.contains("listening at") {
            phases[2] = at;
        }
    }
    (phases, reopened, stopped)
}

/// Times `server`'s starts on the database in `dir`, its page cache let go
/// before each, then with it kept, and notes the median of each phase.
pub fn time_server(bench: &Bench, dir: &Path, server: &Path) {
    let port = free_port();
    for (cold, case) in [(true, "server start to login, cold"), (false, "server start to login, warm")] {
        let mut runs = Vec::new();
        bench.measure_sampled(Case::new(case, "starts"), || {
            if cold {
                uncache(dir);
            }
            let run = start(server, dir, port);
            runs.push(run);
            vec![run.0[3]]
        });
        let not_in_place = runs.iter().filter(|(_, reopened, _)| !reopened).count();
        let mut stops: Vec<Duration> = runs.iter().map(|(_, _, s)| *s).collect();
        stops.sort_unstable();
        note(&format!("{not_in_place} of {} starts did not reopen in place; median stop {:.1} ms", runs.len(), ms(stops[stops.len() / 2])));
        for (n, phase) in PHASES.iter().enumerate() {
            let mut at: Vec<Duration> = runs.iter().map(|(p, _, _)| p[n]).collect();
            at.sort_unstable();
            note(&format!(
                "  {phase:<24} median {:>9.1} ms, from {:>9.1} to {:>9.1} ms",
                ms(at[at.len() / 2]),
                ms(at[0]),
                ms(at[at.len() - 1])
            ));
        }
    }
}
