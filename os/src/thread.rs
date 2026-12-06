//! \[DESIGN\] A thread's CPU clock, which another thread of the process may
//! read while the thread runs (RULES.md D3709). A thread asks for its own
//! clock's id once, by `pthread_getcpuclockid` of `pthread_self` [IEEE Std
//! 1003.1-2017, pthread_getcpuclockid], and any thread reads the CPU time
//! the thread spent by `clock_gettime` of that id [IEEE Std 1003.1-2017,
//! clock_getres]. That is one call of the system, with no file held, where
//! a read of the thread's scheduling counts in `/proc` opens a file kept
//! for the thread's life and formats its counts as text at each read.
//!
//! The id stands for the thread while it runs. Once the thread has ended
//! a read of it fails or, if the system gave its number to a thread since,
//! reads that one, so the caller reads it only while the thread runs, as
//! the database's clocks do (`turborel::threads::Clocks`). Either way no
//! memory is touched but the caller's own.
//!
//! macOS gives no such id, and the crate makes the calls on 64-bit Linux
//! alone.

use std::io;

/// Whether the crate reads threads' CPU clocks on this system.
pub const THREAD_CLOCKS: bool =
    cfg!(all(target_os = "linux", target_pointer_width = "64", not(any(target_arch = "mips64", target_arch = "sparc64"))));

/// The id of this thread's CPU clock, as a number to keep, for
/// `thread_nanos`.
///
/// # Errors
///
/// `pthread_getcpuclockid`'s, and `ErrorKind::Unsupported` where the crate
/// makes no such call.
pub fn this_thread() -> io::Result<u64> {
    sys::this()
}

/// The nanoseconds of CPU the thread of clock `id`, from `this_thread`,
/// spent since it began.
///
/// # Errors
///
/// `clock_gettime`'s, as of a thread that ended, and
/// `ErrorKind::Unsupported` where the crate makes no such call.
pub fn thread_nanos(id: u64) -> io::Result<u64> {
    sys::nanos(id)
}

#[cfg(all(target_os = "linux", target_pointer_width = "64", not(any(target_arch = "mips64", target_arch = "sparc64"))))]
mod sys {
    use std::ffi::{c_int, c_long};
    use std::io;

    /// `clockid_t`, an `int` on Linux.
    type ClockId = c_int;
    /// `pthread_t`, an `unsigned long` in glibc and a pointer in musl, each
    /// one 64-bit word passed in an integer register on these systems, so a
    /// `usize` is passed and returned as either.
    type Pthread = usize;

    /// `struct timespec`, of a 64-bit `time_t` and a `long`.
    #[repr(C)]
    #[derive(Default)]
    struct Timespec {
        sec: i64,
        nanos: c_long,
    }

    /// The nanoseconds of a second.
    const NANOS_PER_SECOND: u64 = 1_000_000_000;

    unsafe extern "C" {
        fn pthread_self() -> Pthread;
        fn pthread_getcpuclockid(thread: Pthread, clock: *mut ClockId) -> c_int;
        fn clock_gettime(clock: ClockId, time: *mut Timespec) -> c_int;
    }

    pub(super) fn this() -> io::Result<u64> {
        // SAFETY: `pthread_self` takes nothing and cannot fail.
        let me = unsafe { pthread_self() };
        let mut clock: ClockId = 0;
        // SAFETY: `me` is the calling thread's own, which runs throughout
        // the call, and `clock` is a `clockid_t` that lives across it and
        // that the call writes alone.
        let failed = unsafe { pthread_getcpuclockid(me, &raw mut clock) };
        if failed != 0_i32 {
            return Err(io::Error::from_raw_os_error(failed));
        }
        Ok(u64::from_ne_bytes(i64::from(clock).to_ne_bytes()))
    }

    pub(super) fn nanos(id: u64) -> io::Result<u64> {
        let clock = ClockId::try_from(i64::from_ne_bytes(id.to_ne_bytes())).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        let mut time = Timespec::default();
        // SAFETY: `time` is a `struct timespec` of this system's layout,
        // which lives across the call and which it writes alone. A clock id
        // of a thread ended is refused by the system, not followed.
        let done = unsafe { clock_gettime(clock, &raw mut time) };
        if done != 0_i32 {
            return Err(io::Error::last_os_error());
        }
        let seconds = u64::try_from(time.sec).unwrap_or(0);
        let nanos = u64::try_from(time.nanos).unwrap_or(0);
        Ok(seconds.saturating_mul(NANOS_PER_SECOND).saturating_add(nanos))
    }
}

#[cfg(not(all(target_os = "linux", target_pointer_width = "64", not(any(target_arch = "mips64", target_arch = "sparc64")))))]
mod sys {
    use std::io;

    pub(super) fn this() -> io::Result<u64> {
        Err(unsupported())
    }

    pub(super) fn nanos(_id: u64) -> io::Result<u64> {
        Err(unsupported())
    }

    /// The error of a call this system does not make.
    fn unsupported() -> io::Error {
        io::Error::new(io::ErrorKind::Unsupported, "the system tells no such thing")
    }
}
