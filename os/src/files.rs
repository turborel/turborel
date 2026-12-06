//! \[DESIGN\] The process's limit of open files, `RLIMIT_NOFILE`, its soft
//! limit, which bounds the descriptors it holds, and its hard limit, up to
//! which it may raise the soft one without privilege [IEEE Std
//! 1003.1-2017, getrlimit] (RULES.md D3708).
//!
//! On macOS a soft limit past `kern.maxfilesperproc` is refused, though the
//! hard limit is commonly unlimited, as its setrlimit(2) says under
//! COMPATIBILITY. So `most_open_files` gives that bound there, for the
//! server to cap what it asks.

use std::io;

/// Whether the crate reads and sets the limit of open files on this
/// system.
pub const OPEN_FILES: bool = cfg!(any(
    all(target_os = "linux", target_pointer_width = "64", not(any(target_arch = "mips64", target_arch = "sparc64"))),
    target_os = "macos"
));

/// A limit, a number of files or none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bound {
    /// At most this many.
    Finite(u64),
    /// No limit, `RLIM_INFINITY`.
    Unlimited,
}

impl Bound {
    /// Its number, none if it is no limit.
    pub fn finite(self) -> Option<u64> {
        match self {
            Bound::Finite(n) => Some(n),
            Bound::Unlimited => None,
        }
    }
}

/// The soft and hard limit of open files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenFiles {
    /// The descriptors the process may hold now.
    pub soft: Bound,
    /// The most the soft limit may be raised to without privilege.
    pub hard: Bound,
}

/// The process's limit of open files now.
///
/// # Errors
///
/// `getrlimit`'s, and `ErrorKind::Unsupported` where the crate makes no
/// such call.
pub fn open_files() -> io::Result<OpenFiles> {
    sys::get()
}

/// Sets the process's limit of open files to `limits`.
///
/// # Errors
///
/// `setrlimit`'s, as a soft limit past the hard one, a hard one raised
/// without privilege, or on macOS a soft one past `kern.maxfilesperproc`;
/// `ErrorKind::Unsupported` where the crate makes no such call.
pub fn set_open_files(limits: OpenFiles) -> io::Result<()> {
    sys::set(limits)
}

/// The most open files the system lets a process's soft limit be, past
/// its hard limit, if it bounds it apart: `kern.maxfilesperproc` on macOS.
/// None elsewhere, where the hard limit is that bound.
pub fn most_open_files() -> Option<u64> {
    sys::most()
}

#[cfg(any(
    all(target_os = "linux", target_pointer_width = "64", not(any(target_arch = "mips64", target_arch = "sparc64"))),
    target_os = "macos"
))]
mod sys {
    use std::ffi::c_int;
    use std::io;

    use super::{Bound, OpenFiles};

    /// `RLIMIT_NOFILE` of the system's `<sys/resource.h>`. It is 7 in
    /// Linux's generic `asm-generic/resource.h`, which every 64-bit
    /// architecture built here takes, and 8 on macOS.
    #[cfg(target_os = "linux")]
    const RLIMIT_NOFILE: c_int = 7;
    #[cfg(target_os = "macos")]
    const RLIMIT_NOFILE: c_int = 8;
    /// `RLIM_INFINITY`, every bit of the 64-bit `rlim_t` on Linux, and
    /// 2^63 - 1 on macOS.
    #[cfg(target_os = "linux")]
    const RLIM_INFINITY: u64 = u64::MAX;
    #[cfg(target_os = "macos")]
    const RLIM_INFINITY: u64 = 0x7FFF_FFFF_FFFF_FFFF;

    /// `struct rlimit`, of two `rlim_t`, each 64 bits wide on these systems.
    #[repr(C)]
    #[derive(Default)]
    struct Rlimit {
        cur: u64,
        max: u64,
    }

    unsafe extern "C" {
        fn getrlimit(resource: c_int, rlim: *mut Rlimit) -> c_int;
        fn setrlimit(resource: c_int, rlim: *const Rlimit) -> c_int;
    }

    /// `raw` as a bound.
    fn bound(raw: u64) -> Bound {
        if raw == RLIM_INFINITY { Bound::Unlimited } else { Bound::Finite(raw) }
    }

    /// `n` as `rlim_t`, every number a limit on Linux, where no limit is
    /// the greatest.
    #[cfg(target_os = "linux")]
    fn finite(n: u64) -> u64 {
        n
    }

    /// `n` as `rlim_t`, a number past `RLIM_INFINITY` held to it on macOS.
    #[cfg(target_os = "macos")]
    fn finite(n: u64) -> u64 {
        n.min(RLIM_INFINITY)
    }

    /// `bound` as `rlim_t`, a number as great as `RLIM_INFINITY` being no
    /// limit.
    fn raw(bound: Bound) -> u64 {
        match bound {
            Bound::Finite(n) => finite(n),
            Bound::Unlimited => RLIM_INFINITY,
        }
    }

    pub(super) fn get() -> io::Result<OpenFiles> {
        let mut limit = Rlimit::default();
        // SAFETY: `limit` is a `struct rlimit` of this system's layout,
        // which lives across the call, and `getrlimit` writes it alone.
        let done = unsafe { getrlimit(RLIMIT_NOFILE, &raw mut limit) };
        if done != 0_i32 {
            return Err(io::Error::last_os_error());
        }
        Ok(OpenFiles { soft: bound(limit.cur), hard: bound(limit.max) })
    }

    pub(super) fn set(limits: OpenFiles) -> io::Result<()> {
        let limit = Rlimit { cur: raw(limits.soft), max: raw(limits.hard) };
        // SAFETY: `limit` is a `struct rlimit` of this system's layout,
        // which lives across the call, and `setrlimit` only reads it.
        let done = unsafe { setrlimit(RLIMIT_NOFILE, &raw const limit) };
        if done != 0_i32 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub(super) fn most() -> Option<u64> {
        None
    }

    #[cfg(target_os = "macos")]
    pub(super) fn most() -> Option<u64> {
        super::per_process::max_files()
    }
}

/// macOS's `kern.maxfilesperproc`, by `sysctlbyname`.
#[cfg(target_os = "macos")]
mod per_process {
    use std::ffi::{CStr, c_char, c_int, c_void};

    /// The name of the bound, `KERN_MAXFILESPERPROC` of `<sys/sysctl.h>`.
    const NAME: &CStr = c"kern.maxfilesperproc";

    unsafe extern "C" {
        fn sysctlbyname(name: *const c_char, old: *mut c_void, old_len: *mut usize, new: *mut c_void, new_len: usize) -> c_int;
    }

    /// The bound, an `int`, if the system tells it and it is positive.
    pub(super) fn max_files() -> Option<u64> {
        let mut value: c_int = 0;
        let mut len = std::mem::size_of::<c_int>();
        // SAFETY: the name is NUL-terminated and lives as long as the
        // program. `value` and `len` live across the call, `len` holds the
        // bytes of `value`, which `sysctlbyname` writes no more than of,
        // and no new value is given, so its pointer is null and its length
        // 0, as the call asks of a read.
        let done = unsafe { sysctlbyname(NAME.as_ptr(), (&raw mut value).cast(), &raw mut len, std::ptr::null_mut(), 0) };
        if done != 0_i32 {
            return None;
        }
        u64::try_from(value).ok().filter(|n| *n > 0)
    }
}

#[cfg(not(any(
    all(target_os = "linux", target_pointer_width = "64", not(any(target_arch = "mips64", target_arch = "sparc64"))),
    target_os = "macos"
)))]
mod sys {
    use std::io;

    use super::OpenFiles;

    pub(super) fn get() -> io::Result<OpenFiles> {
        Err(unsupported())
    }

    pub(super) fn set(_limits: OpenFiles) -> io::Result<()> {
        Err(unsupported())
    }

    /// The error of a call this system does not make.
    fn unsupported() -> io::Error {
        io::Error::new(io::ErrorKind::Unsupported, "the system tells no such thing")
    }

    pub(super) fn most() -> Option<u64> {
        None
    }
}
