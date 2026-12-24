// SPDX-License-Identifier: MIT
// Count successful Rust allocation calls, including reallocations.
// DuckDB's native allocator is outside this counter.
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

pub static CALLS: AtomicUsize = AtomicUsize::new(0);
struct Count;

#[global_allocator]
static COUNT: Count = Count;

fn record(p: *mut u8) -> *mut u8 {
    if !p.is_null() {
        CALLS.fetch_add(1, Relaxed);
    }
    p
}

// SAFETY: all pointers and layouts are forwarded unchanged to System.
unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        record(unsafe { System.alloc(l) })
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        record(unsafe { System.alloc_zeroed(l) })
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
        record(unsafe { System.realloc(p, l, size) })
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
}
