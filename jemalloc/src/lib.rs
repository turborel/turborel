//! jemalloc as a Rust global allocator (RULES.md D765): [`Jemalloc`]
//! hands each request to the jemalloc that `build.rs` builds from the
//! vendored release in `vendor/`. turborel's server program sets it as its
//! global allocator by default. The crate is empty on Windows' MSVC
//! target, whose build jemalloc refuses.
//!
//! jemalloc's non-standard API is used, as it takes an alignment and a
//! size on every call: `mallocx` allocates, `rallocx` resizes and
//! `sdallocx` frees knowing the size, which spares jemalloc a lookup of it.

#![cfg(not(target_env = "msvc"))]

use std::alloc::{GlobalAlloc, Layout};
use std::ffi::{c_int, c_void};

/// The alignment jemalloc gives every allocation of at least that size,
/// its quantum: 16 bytes on every 64-bit target it supports. On 32-bit
/// targets it is 8 or 16, so 8 is taken, which at worst asks for an
/// alignment jemalloc would have given anyway.
const MIN_ALIGN: usize = if cfg!(target_pointer_width = "64") { 16 } else { 8 };

/// `MALLOCX_ZERO` of jemalloc's `jemalloc_macros.h`: the memory is
/// returned zeroed.
const MALLOCX_ZERO: c_int = 0x40;

// The functions of the vendored jemalloc, by the names its prefix gives
// them (build.rs).
unsafe extern "C" {
    #[link_name = "_tr_je_mallocx"]
    fn mallocx(size: usize, flags: c_int) -> *mut c_void;
    #[link_name = "_tr_je_rallocx"]
    fn rallocx(ptr: *mut c_void, size: usize, flags: c_int) -> *mut c_void;
    #[link_name = "_tr_je_sdallocx"]
    fn sdallocx(ptr: *mut c_void, size: usize, flags: c_int);
}

/// The flags that ask jemalloc for an alignment of `align` bytes for an
/// allocation of `size`: none when its own alignment of that size already
/// suffices, that is when `align` is at most its quantum and no larger
/// than `size`; else `MALLOCX_ALIGN(align)`, the alignment's base-2
/// logarithm, as `align` is a power of two.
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

// SAFETY: every method passes jemalloc the layout's size and alignment,
// non-zero sizes by `GlobalAlloc`'s contract, and frees or resizes only
// pointers it returned, with the layout they were allocated with, as
// `GlobalAlloc`'s callers promise.
unsafe impl GlobalAlloc for Jemalloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let flags = flags(layout.align(), layout.size());
        // SAFETY: the size is non-zero by the caller's promise, and the
        // flags name a power-of-two alignment.
        unsafe { mallocx(layout.size(), flags) }.cast()
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let flags = flags(layout.align(), layout.size()) | MALLOCX_ZERO;
        // SAFETY: as in `alloc`; `MALLOCX_ZERO` asks only for zeroes.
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
