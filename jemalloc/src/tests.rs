//! Unit tests of the allocator (RULES.md R-TEST-1, R-TEST-2). Every size
//! from a byte to 64 MiB, at every alignment from 1 to 4096 bytes, is
//! allocated aligned and freed. Zeroed memory reads zero though the memory
//! before it was written. Resizes keep their contents. Many threads
//! allocate and free through it as the test binary's own global allocator.
//! The options built in are those jemalloc runs with.

use std::alloc::{GlobalAlloc, Layout};
use std::sync::mpsc;
use std::thread;

use super::*;

// The test binary allocates through jemalloc too, so the harness and the
// threads below run on it.
#[global_allocator]
static GLOBAL: Jemalloc = Jemalloc;

/// The sizes allocated: a byte, around the quantum and the page, and up to
/// 64 MiB.
const SIZES: [usize; 16] = [1, 2, 3, 7, 8, 15, 16, 17, 100, 4095, 4096, 4097, 16_385, 1 << 20, (1 << 20) + 1, 64 << 20];
/// The alignments asked for, every power of two from 1 to 4096.
const ALIGNS: [usize; 13] = [1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096];
/// Allocations of one layout held at once, so a layout's alignment is seen
/// at several addresses, not one that happens to suit it.
const HELD: usize = 4;
/// What memory is written with before it is freed.
const DIRTY: u8 = 0xA5;
/// The largest size allocated or resized to, 64 MiB.
const LARGEST: usize = 64 << 20;
/// The alignments the resizes keep: none asked, the quantum, a cache line
/// and a page.
const RESIZE_ALIGNS: [usize; 4] = [1, 16, 64, 4096];

/// Allocates `layout`, zeroed if `zeroed`, failing the test on null.
fn allocate(layout: Layout, zeroed: bool) -> *mut u8 {
    let ptr = if zeroed {
        // SAFETY: every layout of the tests has a non-zero size.
        unsafe { GLOBAL.alloc_zeroed(layout) }
    } else {
        // SAFETY: as above.
        unsafe { GLOBAL.alloc(layout) }
    };
    assert!(!ptr.is_null(), "{layout:?}");
    assert!(ptr.addr().is_multiple_of(layout.align()), "{layout:?} at {ptr:p}");
    ptr
}

/// The `len` bytes at `ptr`.
fn bytes<'a>(ptr: *mut u8, len: usize) -> &'a mut [u8] {
    // SAFETY: the tests pass a live allocation of at least `len` bytes,
    // used by nothing else while the slice lives.
    unsafe { std::slice::from_raw_parts_mut(ptr, len) }
}

/// Frees `ptr`, allocated with `layout`.
fn free(ptr: *mut u8, layout: Layout) {
    // SAFETY: the tests pass a pointer `GLOBAL` returned for `layout`,
    // freed once.
    unsafe { GLOBAL.dealloc(ptr, layout) }
}

/// `LARGEST` bytes of `byte`, compared with by `memcmp`, so the largest
/// allocations are read whole in little time though tests build unoptimized.
fn filled(byte: u8) -> Vec<u8> {
    vec![byte; LARGEST]
}

/// Verifies: [DESIGN] RULES.md D765. Every size from a byte to 64 MiB, at
/// every alignment from 1 to 4096, is allocated at an address of that
/// alignment, holds its every byte, and is freed. Several are held at once,
/// so a size smaller than its alignment, as a byte at 16, is seen to be
/// asked of jemalloc with its alignment.
#[test]
fn every_size_and_alignment_is_allocated_aligned_and_freed() {
    let dirty = filled(DIRTY);
    for size in SIZES {
        for align in ALIGNS {
            let layout = Layout::from_size_align(size, align).unwrap();
            let held: Vec<*mut u8> = (0..HELD).map(|_| allocate(layout, false)).collect();
            for &ptr in &held {
                bytes(ptr, size).fill(DIRTY);
            }
            for ptr in held {
                assert!(bytes(ptr, size) == &dirty[..size], "{layout:?}");
                free(ptr, layout);
            }
        }
    }
}

/// Verifies: [DESIGN] RULES.md D765. Memory allocated zeroed reads zero at
/// every size and alignment, though the same layout's memory freed just
/// before it, which jemalloc hands out again, was written.
#[test]
fn zeroed_memory_reads_zero() {
    let clear = filled(0);
    for size in SIZES {
        for align in ALIGNS {
            let layout = Layout::from_size_align(size, align).unwrap();
            let dirty = allocate(layout, false);
            bytes(dirty, size).fill(DIRTY);
            free(dirty, layout);
            let zeroed = allocate(layout, true);
            assert!(bytes(zeroed, size) == &clear[..size], "{layout:?}");
            free(zeroed, layout);
        }
    }
}

/// Verifies: [DESIGN] RULES.md D765. A resize from a byte up to 64 MiB,
/// doubling, and back down, halving, keeps the contents up to the smaller
/// size at every step, at its alignment.
#[test]
fn growing_and_shrinking_resizes_keep_contents() {
    let pattern: Vec<u8> = (0..LARGEST).map(|at| u8::try_from(at % 251).unwrap()).collect();
    for align in RESIZE_ALIGNS {
        let mut layout = Layout::from_size_align(1, align).unwrap();
        let mut ptr = allocate(layout, false);
        bytes(ptr, 1).copy_from_slice(&pattern[..1]);
        let doublings = std::iter::successors(Some(2_usize), |s| s.checked_mul(2)).take_while(|s| *s <= LARGEST);
        let sizes: Vec<usize> = doublings.clone().chain(doublings.collect::<Vec<_>>().into_iter().rev().skip(1)).chain([1]).collect();
        for size in sizes {
            // SAFETY: `ptr` is live, allocated with `layout`, and `size`
            // is non-zero.
            ptr = unsafe { GLOBAL.realloc(ptr, layout, size) };
            assert!(!ptr.is_null() && ptr.addr().is_multiple_of(align), "{size} at {align}");
            let kept = layout.size().min(size);
            assert!(bytes(ptr, kept) == &pattern[..kept], "{size} at {align}");
            bytes(ptr, size)[kept..].copy_from_slice(&pattern[kept..size]);
            layout = Layout::from_size_align(size, align).unwrap();
        }
        free(ptr, layout);
    }
}

/// Threads that allocate at once.
const THREADS: u8 = 16;
/// Allocations each thread makes.
const ROUNDS: usize = 2_000;

/// What one of `many_threads_allocate_and_free`'s threads does, `id` its
/// number and the byte it fills with. It allocates `ROUNDS` buffers of
/// sizes that vary. It hands every third to `send` and keeps the others.
/// Every seventh round it frees half of those it keeps.
fn churn(id: u8, send: &mpsc::Sender<Vec<u8>>) {
    let mut kept = Vec::new();
    for round in 0..ROUNDS {
        let buffer = vec![id; SIZES[round % 10].wrapping_add(round)];
        if round.is_multiple_of(3) {
            send.send(buffer).unwrap();
        } else {
            kept.push(buffer);
        }
        if round.is_multiple_of(7) {
            kept.truncate(kept.len() >> 1);
        }
    }
    assert!(kept.iter().all(|b| b.iter().all(|x| *x == id)));
}

/// Verifies: [DESIGN] RULES.md D765. Many threads allocate, fill and free
/// through the allocator at once, each freeing what it made and what
/// another thread made and handed it, and every allocation keeps what its
/// thread wrote.
#[test]
fn many_threads_allocate_and_free() {
    let (send, receive) = mpsc::channel::<Vec<u8>>();
    thread::scope(|scope| {
        for id in 0..THREADS {
            let send = send.clone();
            scope.spawn(move || churn(id, &send));
        }
        drop(send);
        scope.spawn(move || {
            for buffer in receive {
                let first = buffer[0];
                assert!(first < THREADS && buffer.iter().all(|x| *x == first));
            }
        });
    });
}

/// Verifies: [DESIGN] RULES.md D765. No flags are asked of jemalloc where
/// its own alignment of a size suffices. `MALLOCX_ALIGN`, the alignment's
/// logarithm, is asked where the alignment exceeds the quantum or the
/// size. MC/DC of `align <= MIN_ALIGN && align <= size` is shown by three
/// cases. (8, 8), both true, gives none. (32, 64), the first false, and
/// (16, 1), the second false, give the alignment.
#[test]
fn flags_ask_an_alignment_only_beyond_what_jemalloc_gives() {
    assert_eq!(flags(8, 8), 0_i32);
    assert_eq!(flags(1, 1), 0_i32);
    assert_eq!(flags(MIN_ALIGN, 4096), 0_i32);
    assert_eq!(flags(32, 64), 5_i32);
    assert_eq!(flags(16, 1), 4_i32);
    assert_eq!(flags(4096, 1 << 20), 12_i32);
}

/// Verifies: [DESIGN] RULES.md D765. jemalloc runs with no arena for huge
/// allocations, as `MALLOC_CONF` builds it in, its oversize threshold read
/// back as 0 where jemalloc's own default is 8 MiB.
#[test]
fn the_options_built_in_are_those_jemalloc_runs_with() {
    let (mut threshold, mut len) = (usize::MAX, size_of::<usize>());
    // SAFETY: the name is a NUL-terminated string, and `old` points to a
    // `usize` of `len` bytes, the size jemalloc writes for this option.
    let read = unsafe { mallctl(c"opt.oversize_threshold".as_ptr(), (&raw mut threshold).cast(), &raw mut len, std::ptr::null_mut(), 0) };
    assert_eq!((read, len), (0_i32, size_of::<usize>()));
    assert_eq!(threshold, 0_usize);
}

/// The size of each block freed before a purge, past the thread caches'
/// largest, so a free hands its pages to the arena, dirty.
const PURGED: usize = 256 << 10;
/// The blocks freed before a purge.
const PURGED_BLOCKS: usize = 64;

/// The dirty pages of this thread's arena, unused and not yet given back,
/// as jemalloc's statistics count them, read afresh.
fn dirty_pages() -> usize {
    let (mut epoch, epoch_len) = (1_u64, size_of::<u64>());
    // SAFETY: the name is a NUL-terminated string, and the new value points
    // to a `u64` of `epoch_len` bytes, which a write of `epoch` takes. No
    // old value is read.
    let refreshed = unsafe { mallctl(c"epoch".as_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), (&raw mut epoch).cast(), epoch_len) };
    assert_eq!(refreshed, 0_i32);
    let (mut arena, mut len) = (0_u32, size_of::<u32>());
    // SAFETY: the name is a NUL-terminated string, and `old` points to an
    // unsigned of `len` bytes, the size jemalloc writes for this control.
    let read = unsafe { mallctl(c"thread.arena".as_ptr(), (&raw mut arena).cast(), &raw mut len, std::ptr::null_mut(), 0) };
    assert_eq!(read, 0_i32);
    let name = std::ffi::CString::new(format!("stats.arenas.{arena}.pdirty")).unwrap();
    let (mut pages, mut pages_len) = (0_usize, size_of::<usize>());
    // SAFETY: as above, `old` a `usize` of `pages_len` bytes, as jemalloc
    // writes a count of pages.
    let counted = unsafe { mallctl(name.as_ptr(), (&raw mut pages).cast(), &raw mut pages_len, std::ptr::null_mut(), 0) };
    assert_eq!(counted, 0_i32);
    pages
}

/// Verifies: [DESIGN] RULES.md D2964. Blocks freed leave their pages dirty
/// in the arena, kept for reuse until they decay. A purge gives them back
/// to the system at once, so the arena holds fewer dirty pages after it.
#[test]
fn a_purge_gives_freed_pages_back() {
    let layout = Layout::from_size_align(PURGED, 1).unwrap();
    let held: Vec<*mut u8> = (0..PURGED_BLOCKS).map(|_| allocate(layout, false)).collect();
    for &ptr in &held {
        bytes(ptr, PURGED).fill(DIRTY);
        // SAFETY: `ptr` came from `GLOBAL` with `layout`, and is freed once.
        unsafe { GLOBAL.dealloc(ptr, layout) };
    }
    let before = dirty_pages();
    assert!(before > 0, "the blocks freed are dirty pages");
    assert!(purge());
    assert!(dirty_pages() < before, "fewer dirty pages than the {before} before");
}
