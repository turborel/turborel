//! \[DESIGN\] The few calls of the operating system Turborel's server makes
//! that the standard library does not (RULES.md D3708). They are its limit
//! of open files, read and set as the server starts (`getrlimit` and
//! `setrlimit` of `RLIMIT_NOFILE` [IEEE Std 1003.1-2017, getrlimit]), the
//! most a process may hold on macOS (`kern.maxfilesperproc`), and a
//! thread's CPU clock, which another thread of the process reads while it
//! runs (`pthread_getcpuclockid` and `clock_gettime` [IEEE Std
//! 1003.1-2017, pthread_getcpuclockid, clock_getres]).
//!
//! The functions are the C library's, which the standard library links
//! already, declared here as the system's headers declare them. Each
//! unsafe block makes one call and says why the call is sound. The crate
//! makes them on 64-bit Linux, where `rlim_t` is 64 bits wide whether the
//! C library is glibc or musl, and on macOS. Elsewhere each function says
//! the system tells nothing (`ErrorKind::Unsupported`). Windows has no
//! limit of open files to raise, as the server's manual says.

mod files;
mod thread;

pub use files::{Bound, OPEN_FILES, OpenFiles, most_open_files, open_files, set_open_files};
pub use thread::{THREAD_CLOCKS, this_thread, thread_nanos};

// Unit tests of the calls on the system they run on (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
