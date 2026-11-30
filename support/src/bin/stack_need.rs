//! `stack_need` measures the stack each of the deepest statements
//! Turborel's limits allow needs (`turborel_test_support::stack`, RULES.md
//! D1472). Of each case it finds, by halving, the smallest stack, to
//! `STEP`, on which it runs. Each try is a process of its own, started by
//! `stack_need CASE BYTES`, which makes the case on a large thread and runs
//! it on a thread of BYTES. A stack too small aborts that process alone.
//! It prints each case's need in KiB, then the most of them. Built as a
//! test is, its frames are those of the tests; built with `--release`,
//! those of the server.

#![expect(clippy::print_stdout, clippy::print_stderr, reason = "a command-line tool reports by printing (RULES.md R-DEV-3)")]

use std::env;
use std::process::{Command, ExitCode};
use std::thread;

use turborel_test_support::stack::{made, names, run};

/// The finest a need is found to.
const STEP: usize = 16 << 10;
/// The least stack tried.
const LEAST: usize = 64 << 10;
/// The most stack tried. A case that needs more is shown as needing it.
const MOST: usize = 256 << 20;
/// Bytes in a KiB.
const KIB: usize = 1 << 10;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.as_slice() {
        [] => measure(),
        [case, bytes] => match bytes.parse() {
            Ok(bytes) => once(case, bytes),
            Err(_) => usage(),
        },
        _ => usage(),
    }
}

/// How it is run.
fn usage() -> ExitCode {
    eprintln!("usage: stack_need [CASE BYTES]");
    ExitCode::FAILURE
}

/// Runs the case `case` on a thread of `bytes`, and says how it went.
fn once(case: &str, bytes: usize) -> ExitCode {
    let deep = made(case);
    let ran = thread::Builder::new().name("stack-need".to_owned()).stack_size(bytes).spawn(move || run(&deep));
    match ran.map(thread::JoinHandle::join) {
        Ok(Ok(Ok(()))) => ExitCode::SUCCESS,
        Ok(Ok(Err(why))) => {
            eprintln!("{case}: {why}");
            ExitCode::SUCCESS
        }
        Ok(Err(_)) | Err(_) => ExitCode::FAILURE,
    }
}

/// Whether the case `case` runs on a thread of `bytes`, in a process of
/// its own.
fn fits(case: &str, bytes: usize) -> bool {
    let Ok(me) = env::current_exe() else { return false };
    Command::new(me).args([case, &bytes.to_string()]).status().is_ok_and(|s| s.success())
}

/// Prints the need of each case, and the most.
fn measure() -> ExitCode {
    let mut most = (0_usize, "");
    for case in names() {
        let fit = fits(case, MOST);
        let need = if fit { least(case) } else { MOST };
        println!("{case}\t{} KiB{}", kib(need), if need >= MOST { " or more" } else { "" });
        if need > most.0 {
            most = (need, case);
        }
    }
    println!("most\t{} KiB, of {}", kib(most.0), most.1);
    ExitCode::SUCCESS
}

/// `bytes` in KiB.
fn kib(bytes: usize) -> usize {
    bytes.checked_div(KIB).unwrap_or(0)
}

/// The least stack, to `STEP`, on which `case` runs, of `LEAST` at least.
fn least(case: &str) -> usize {
    let (mut fails, mut runs) = (LEAST.saturating_sub(STEP), MOST);
    let fit = fits(case, LEAST);
    if fit {
        return LEAST;
    }
    while runs.saturating_sub(fails) > STEP {
        let mid = fails.saturating_add(runs.saturating_sub(fails).checked_div(2).unwrap_or(0));
        let fit = fits(case, mid);
        if fit { runs = mid } else { fails = mid }
    }
    runs
}
