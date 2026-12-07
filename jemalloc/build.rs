//! Builds jemalloc's vendored C source, `vendor/`, into a static library
//! in `OUT_DIR` with its own configure and make, and tells cargo to link
//! it (RULES.md D765). Its functions take the prefix `_tr_je_` and its
//! internal symbols a namespace of their own, so none collides with the C
//! library's `malloc`. On Windows' MSVC target, whose build jemalloc
//! refuses, nothing is built and the crate is empty.
//!
//! The lines this script writes to its standard output are cargo's
//! instructions, the one way a build script speaks to cargo.

use std::env;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The vendored release, relative to the crate.
const VENDOR: &str = "vendor";
/// jemalloc's version as its configure takes it, the release tag's
/// commit, so configure never asks git: the vendored tree sits inside
/// Turborel's repository, whose tags are not jemalloc's.
const VERSION: &str = "5.4.0-0-g7a34f18502e7b222724097cdcd499b437d189acc";
/// The prefix of jemalloc's public functions, `_tr_je_mallocx` and so on.
const PREFIX: &str = "_tr_je_";
/// The namespace of jemalloc's internal symbols.
const PRIVATE: &str = "_tr_je_private_";
/// jemalloc's options built into the library, as `--with-malloc-conf`
/// takes them (`name:value,...`). An operator's `_TR_JE_MALLOC_CONF` in
/// the environment still overrides them, as jemalloc reads its
/// environment after its built-in options. `oversize_threshold:0` keeps
/// allocations of 8 MiB and more out of jemalloc's arena for huge ones,
/// which hands their pages back to the system at each free, so a
/// statement's large tables reuse the pages the one before freed
/// (RULES.md D765). `background_thread:true` and `dirty_decay_ms:1000`
/// have a thread of jemalloc's own give freed pages back to the system
/// within a second or two, even while nothing allocates, so the process's
/// resident memory follows what its budget counts (D3910).
/// `max_background_threads:1` has one such thread serve every arena, as
/// its work is a decay one thread keeps up with and each thread that wakes
/// spends a quota of processors (D765).
const MALLOC_CONF: &str = "oversize_threshold:0,background_thread:true,dirty_decay_ms:1000,max_background_threads:1";
/// Options of configure: the static library alone, without C++ or the
/// manual.
const OPTIONS: [&str; 4] = ["--disable-cxx", "--disable-shared", "--enable-static", "--disable-doc"];
/// The make target that builds the static libraries alone.
const TARGET: &str = "build_lib_static";
/// The static libraries make builds, the position-independent one first,
/// as the program is linked position-independent where the platform can.
const LIBRARIES: [&str; 2] = ["jemalloc_pic", "jemalloc"];
/// Apple's targets' vendor, where jemalloc would make itself the
/// process's default malloc zone, taking the C library's allocations too,
/// unless built without its zone.
const APPLE: &str = "apple";
/// The option of configure that builds jemalloc without its zone.
const NO_ZONE: &str = "--disable-zone-allocator";
/// The target environment whose build jemalloc refuses.
const MSVC: &str = "msvc";
/// Targets whose make is not GNU make, which jemalloc's Makefile needs.
const BSDS: [&str; 4] = ["freebsd", "openbsd", "netbsd", "dragonfly"];

fn main() -> Result<(), String> {
    say("cargo:rerun-if-changed=build.rs")?;
    say(&format!("cargo:rerun-if-changed={VENDOR}"))?;
    for name in ["CC", "CFLAGS", "TARGET_CC", "NUM_JOBS"] {
        say(&format!("cargo:rerun-if-env-changed={name}"))?;
    }
    if var("CARGO_CFG_TARGET_ENV").is_ok_and(|e| e == MSVC) {
        return Ok(());
    }
    let out = PathBuf::from(var("OUT_DIR")?);
    let source = PathBuf::from(var("CARGO_MANIFEST_DIR")?).join(VENDOR);
    let build = out.join("build");
    // Each build starts empty. make's records of an earlier build name the
    // headers of the source it was made of, and a new version may lack them.
    if build.exists() {
        std::fs::remove_dir_all(&build).map_err(|e| format!("cannot empty {}: {e}", build.display()))?;
    }
    std::fs::create_dir_all(&build).map_err(|e| format!("cannot make {}: {e}", build.display()))?;
    configure(&source, &build)?;
    make(&build)?;
    link(&build)
}

/// Runs the vendored configure in `build`, out of the source tree, for
/// cargo's target and with its compiler.
fn configure(source: &Path, build: &Path) -> Result<(), String> {
    let (target, host) = (var("TARGET")?, var("HOST")?);
    let mut command = Command::new("sh");
    command.current_dir(build).arg(source.join("configure"));
    command.arg(format!("--with-version={VERSION}"));
    command.arg(format!("--with-jemalloc-prefix={PREFIX}"));
    command.arg(format!("--with-private-namespace={PRIVATE}"));
    command.args(OPTIONS);
    if !MALLOC_CONF.is_empty() {
        command.arg(format!("--with-malloc-conf={MALLOC_CONF}"));
    }
    if var("CARGO_CFG_TARGET_VENDOR").is_ok_and(|v| v == APPLE) {
        command.arg(NO_ZONE);
    }
    if target != host {
        command.arg(format!("--host={target}")).arg(format!("--build={host}"));
    }
    command.env("CC", compiler(&target, &host));
    run(&mut command, "configure")
}

/// Runs make in `build` for the static libraries, with as many jobs as
/// cargo gives the script.
fn make(build: &Path) -> Result<(), String> {
    let os = var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let program = if BSDS.contains(&os.as_str()) { "gmake" } else { "make" };
    let jobs = var("NUM_JOBS").unwrap_or_else(|_| String::from("1"));
    let mut command = Command::new(program);
    command.current_dir(build).arg(format!("-j{jobs}")).arg(TARGET);
    run(&mut command, "make")
}

/// Tells cargo to link the library make built, and what it needs.
fn link(objects: &Path) -> Result<(), String> {
    let lib = objects.join("lib");
    let found = LIBRARIES.iter().find(|name| lib.join(format!("lib{name}.a")).is_file());
    let name = found.ok_or_else(|| format!("make built no static library in {}", lib.display()))?;
    say(&format!("cargo:rustc-link-search=native={}", lib.display()))?;
    say(&format!("cargo:rustc-link-lib=static={name}"))?;
    let unix = var("CARGO_CFG_TARGET_FAMILY").is_ok_and(|f| f.split(',').any(|f| f == "unix"));
    let apple = var("CARGO_CFG_TARGET_VENDOR").is_ok_and(|v| v == APPLE);
    if unix && !apple {
        say("cargo:rustc-link-lib=pthread")?;
    }
    Ok(())
}

/// The C compiler for `target`, by cargo's conventions. It is the first
/// set of `CC_<target>` with dashes or underscores, `TARGET_CC` for a
/// cross build and `CC`, else `cc`.
fn compiler(target: &str, host: &str) -> String {
    let underscored = target.replace('-', "_");
    let mut names = vec![format!("CC_{target}"), format!("CC_{underscored}")];
    if target != host {
        names.push(String::from("TARGET_CC"));
    }
    names.push(String::from("CC"));
    names.iter().find_map(|name| env::var(name).ok()).unwrap_or_else(|| String::from("cc"))
}

/// Runs `command`, the step `step`, failing if it does not succeed.
fn run(command: &mut Command, step: &str) -> Result<(), String> {
    let status = command.status().map_err(|e| format!("cannot run jemalloc's {step}: {e}"))?;
    if status.success() { Ok(()) } else { Err(format!("jemalloc's {step} failed: {status}")) }
}

/// The variable `name` of cargo's environment.
fn var(name: &str) -> Result<String, String> {
    env::var(name).map_err(|e| format!("cargo set no {name}: {e}"))
}

/// Writes one instruction to cargo.
fn say(line: &str) -> Result<(), String> {
    writeln!(io::stdout(), "{line}").map_err(|e| format!("cannot write to cargo: {e}"))
}
