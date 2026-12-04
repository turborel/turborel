//! jemalloc as a Rust global allocator (RULES.md D765). `Jemalloc` hands
//! each request to the jemalloc that `build.rs` builds from the vendored
//! release in `vendor/`. Turborel's server program sets it as its global
//! allocator by default. The crate is empty on Windows' MSVC target,
//! whose build jemalloc refuses.
//!
//! The crate calls jemalloc's non-standard API, because it takes an
//! alignment and a size on every call. `mallocx` allocates and `rallocx`
//! resizes. `sdallocx` frees knowing the size, which spares jemalloc a
//! lookup of it. `purge` gives the pages freed back to the system at once
//! (RULES.md D2964), through `mallctl`, jemalloc's control.

#![cfg(not(target_env = "msvc"))]

use std::alloc::{GlobalAlloc, Layout};
use std::ffi::{CStr, c_char, c_int, c_void};

/// The alignment jemalloc gives every allocation of at least that size,
/// its quantum. It is 16 bytes on every 64-bit target jemalloc supports.
/// On 32-bit targets it is 8 or 16, so 8 is taken. At worst that asks for
/// an alignment jemalloc would have given anyway.
const MIN_ALIGN: usize = if cfg!(target_pointer_width = "64") { 16 } else { 8 };

/// `MALLOCX_ZERO` of jemalloc's `jemalloc_macros.h`, which asks for the
/// memory zeroed.
const MALLOCX_ZERO: c_int = 0x40;

/// The control that purges every arena, `arena.<i>.purge` of
/// `MALLCTL_ARENAS_ALL`, which is 4096 in jemalloc's `jemalloc_macros.h`.
/// It hands the arenas' unused dirty pages back to the system at once,
/// rather than as their decay would, over seconds.
const PURGE_ALL: &CStr = c"arena.4096.purge";

// The functions of the vendored jemalloc, by the names its prefix gives
// them (build.rs).
unsafe extern "C" {
    #[link_name = "_tr_je_mallocx"]
    fn mallocx(size: usize, flags: c_int) -> *mut c_void;
    #[link_name = "_tr_je_rallocx"]
    fn rallocx(ptr: *mut c_void, size: usize, flags: c_int) -> *mut c_void;
    #[link_name = "_tr_je_sdallocx"]
    fn sdallocx(ptr: *mut c_void, size: usize, flags: c_int);
    #[link_name = "_tr_je_mallctl"]
    fn mallctl(name: *const c_char, old: *mut c_void, old_len: *mut usize, new: *mut c_void, new_len: usize) -> c_int;
}

/// \[DESIGN\] Gives the pages every arena freed and keeps back to the
/// system at once, as a server does once its memory limit falls (RULES.md
/// D2964). It says whether jemalloc purged them.
pub fn purge() -> bool {
    // SAFETY: the name is a NUL-terminated string that lives as long as the
    // program. A purge reads no old value and takes no new one, so the
    // other pointers are null and the new value's length is 0, as
    // `mallctl` asks of a control that takes neither.
    let done = unsafe { mallctl(PURGE_ALL.as_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), 0) };
    done == 0
}

/// The flags that ask jemalloc for an alignment of `align` bytes for an
/// allocation of `size`. They are none when jemalloc's own alignment of
/// that size suffices, that is when `align` is at most its quantum and no
/// larger than `size`. Else they are `MALLOCX_ALIGN(align)`, the base-2
/// logarithm of `align`, which is a power of two.
fn flags(align: usize, size: usize) -> c_int {
    if align <= MIN_ALIGN && align <= size {
        0
    } else {
        // A power of two below 2^usize::BITS has fewer than 64 trailing
        // zeros, which fits any `c_int`.
        c_int::try_from(align.trailing_zeros()).unwrap_or(c_int::MAX)
    }
}

/// jemalloc as a [`GlobalAlloc`], set with `#[global_allocator]`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Jemalloc;

// SAFETY: jemalloc returns null or memory of at least the size asked, at
// the alignment the flags ask. Where the flags ask none, its own alignment
// of the size is at least the layout's, by `flags`. Every size passed is
// non-zero, by `GlobalAlloc`'s contract. Only pointers jemalloc returned
// are freed or resized, each with the layout it was allocated with, as
// `GlobalAlloc`'s callers promise. So the layout's flags at a free are
// those it was allocated or last resized with.
unsafe impl GlobalAlloc for Jemalloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let flags = flags(layout.align(), layout.size());
        // SAFETY: the size is non-zero by the caller's promise. The flags
        // are none or the layout's power-of-two alignment, and `Layout`
        // keeps the size rounded up to it within `isize::MAX`.
        unsafe { mallocx(layout.size(), flags) }.cast()
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let flags = flags(layout.align(), layout.size()) | MALLOCX_ZERO;
        // SAFETY: as in `alloc`. `MALLOCX_ZERO` asks only for zeroes.
        unsafe { mallocx(layout.size(), flags) }.cast()
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let flags = flags(layout.align(), layout.size());
        // SAFETY: `ptr` came from this allocator with `layout`, by the
        // caller's promise, so jemalloc owns it and knows it by that size
        // and alignment.
        unsafe { sdallocx(ptr.cast(), layout.size(), flags) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let flags = flags(layout.align(), new_size);
        // SAFETY: `ptr` came from this allocator with `layout`, and
        // `new_size` is non-zero, by the caller's promise. jemalloc keeps
        // the alignment the flags ask for and the contents up to the
        // smaller size.
        unsafe { rallocx(ptr.cast(), new_size, flags) }.cast()
    }
}

#[cfg(test)]
mod tests;
