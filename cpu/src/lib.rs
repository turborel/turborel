//! The processor the calling thread runs on, as the system tells it
//! (RULES.md D3962). The server admits a request to a worker per processor
//! by it, so no processor sits idle while a request on it waits for a
//! worker another processor's requests hold.
//!
//! On Linux it is `sched_getcpu`, of the C library. Glibc and musl both
//! give it, and on the processors Linux runs most it reads the vDSO, so it
//! enters no kernel. Elsewhere there is no such call, and `current` is
//! `None`, so the server admits by its one count for every processor.
//!
//! The answer is where the thread ran at the call. The scheduler may move
//! the thread at once, so it is a hint, right while the thread stays.

use std::ffi::c_int;

#[cfg(any(target_os = "linux", target_os = "android"))]
unsafe extern "C" {
    /// The number of the processor the calling thread runs on, or -1 with
    /// `errno` set if the system cannot tell it.
    fn sched_getcpu() -> c_int;
}

/// The number of the processor the calling thread runs on now, if the
/// system tells it.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn current() -> Option<usize> {
    // SAFETY: `sched_getcpu` takes nothing, reads no memory of the caller's
    // and writes only the thread's own `errno`. It is safe to call from any
    // thread at any time.
    let cpu = unsafe { sched_getcpu() };
    usize::try_from(cpu).ok()
}

/// No system call tells it here.
#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub fn current() -> Option<usize> {
    None
}

// Unit tests of the answer (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D3962. On Linux the calling thread is
    /// told a processor, one the system has. Which one is the scheduler's
    /// choice, so the server's tests of admission show the use of it.
    #[test]
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn a_thread_is_told_a_processor() {
        let cpu = current().unwrap();
        let files = std::fs::read_dir("/sys/devices/system/cpu").unwrap();
        let named = files.filter_map(Result::ok).any(|f| f.file_name().to_str() == Some(&format!("cpu{cpu}")));
        assert!(named, "processor {cpu} is one the system has");
    }

    /// Verifies: [EXTENSION] RULES.md D3962. Where no call tells it, no
    /// processor is told.
    #[test]
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    fn no_processor_is_told_where_no_call_tells_it() {
        assert_eq!(current(), None);
    }
}
