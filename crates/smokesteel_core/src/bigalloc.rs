//! Large blocks recycled inside the process (a global allocator over the system one).
//!
//! The Windows heap takes every block over ~0.5 MB from the OS and gives it straight back when freed; each trip locks
//! the whole process's memory map and the pages arrive one fault at a time. With background workers (support checks,
//! mesh builders) doing that all the time, every other thread waits: a frame recorded in 3 ms took 15 ms while they
//! worked. Blocks from `MIN` to `MAX` bytes are kept on free lists here instead (at most `KEEP` bytes of them), sizes
//! rounded up to an eighth of a power of two. Everything else goes to the system allocator untouched.
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};

const MIN: usize = 32 << 10;
const MAX: usize = 32 << 20;
/// Most freed memory held back for reuse.
const KEEP: usize = 256 << 20;
/// Size steps per doubling, and lists in all (32 KB … 32 MB: ten doublings).
const STEPS: usize = 8;
const LISTS: usize = 10 * STEPS + 1;

struct List {
    busy: AtomicBool,
    head: AtomicPtr<u8>,
}

pub struct BigAlloc {
    lists: [List; LISTS],
    held: AtomicUsize,
}

/// The list for `size` and the bytes its blocks have (`MIN` < size <= `MAX`).
#[inline]
fn class(size: usize) -> (usize, usize) {
    // the doubling `size` falls in: base < size <= 2 * base
    let e = (usize::BITS - 1 - (size - 1).leading_zeros()) as usize;
    let (base, step) = (1usize << e, (1usize << e) / STEPS);
    let k = (size - base).div_ceil(step);
    ((e - MIN.trailing_zeros() as usize) * STEPS + k, base + k * step)
}

#[inline]
fn ours(l: &Layout) -> bool {
    l.size() > MIN && l.size() <= MAX && l.align() <= 16
}

impl BigAlloc {
    pub const fn new() -> Self {
        BigAlloc { lists: [const { List { busy: AtomicBool::new(false), head: AtomicPtr::new(std::ptr::null_mut()) } }; LISTS], held: AtomicUsize::new(0) }
    }

    /// Run `f` with list `k` to itself (a few instructions long, so waiting spins).
    #[inline]
    fn with<R>(&self, k: usize, f: impl FnOnce(&AtomicPtr<u8>) -> R) -> R {
        let l = &self.lists[k];
        while l.busy.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            std::hint::spin_loop();
        }
        let r = f(&l.head);
        l.busy.store(false, Ordering::Release);
        r
    }

    fn reuse(&self, k: usize, bytes: usize) -> *mut u8 {
        let p = self.with(k, |h| {
            let p = h.load(Ordering::Relaxed);
            if !p.is_null() {
                // SAFETY: a block on the list is free, and its first word holds the next one (`dealloc`)
                h.store(unsafe { *(p as *mut *mut u8) }, Ordering::Relaxed);
            }
            p
        });
        if !p.is_null() {
            self.held.fetch_sub(bytes, Ordering::Relaxed);
        }
        p
    }
}

// SAFETY: a block's list and true size follow from its layout alone, so `dealloc` finds what `alloc` used; blocks come
// from the system allocator with that rounded size and 16-byte alignment, and a block is on a list only while free.
unsafe impl GlobalAlloc for BigAlloc {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if !ours(&l) {
            return System.alloc(l);
        }
        let (k, bytes) = class(l.size());
        let p = self.reuse(k, bytes);
        if p.is_null() {
            System.alloc(Layout::from_size_align_unchecked(bytes, 16))
        } else {
            p
        }
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        if !ours(&l) {
            return System.alloc_zeroed(l);
        }
        let (k, bytes) = class(l.size());
        let p = self.reuse(k, bytes);
        if p.is_null() {
            return System.alloc_zeroed(Layout::from_size_align_unchecked(bytes, 16));
        }
        std::ptr::write_bytes(p, 0, l.size());
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if !ours(&l) {
            return System.dealloc(p, l);
        }
        let (k, bytes) = class(l.size());
        if self.held.fetch_add(bytes, Ordering::Relaxed) + bytes > KEEP {
            self.held.fetch_sub(bytes, Ordering::Relaxed);
            return System.dealloc(p, Layout::from_size_align_unchecked(bytes, 16));
        }
        self.with(k, |h| {
            *(p as *mut *mut u8) = h.load(Ordering::Relaxed);
            h.store(p, Ordering::Relaxed);
        });
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
        let new = Layout::from_size_align_unchecked(size, l.align());
        match (ours(&l), ours(&new)) {
            (false, false) => return System.realloc(p, l, size),
            (true, true) if class(l.size()).0 == class(size).0 => return p,
            _ => {}
        }
        let q = self.alloc(new);
        if !q.is_null() {
            std::ptr::copy_nonoverlapping(p, q, l.size().min(size));
            self.dealloc(p, l);
        }
        q
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_cover_their_sizes() {
        let mut last = (0, 0);
        for size in (MIN + 1..=MAX).step_by(4099).chain([MIN + 1, 2 * MIN, 2 * MIN + 1, MAX]) {
            let (k, bytes) = class(size);
            assert!(k < LISTS && bytes >= size && bytes <= size + size / 7, "{size}: list {k}, {bytes}");
            // the same list always holds the same size
            assert_eq!(class(bytes), (k, bytes));
            if size > last.0 && last.0 > 0 && size - last.0 == 4099 {
                assert!(bytes >= last.1);
            }
            last = (size, bytes);
        }
    }

    #[test]
    fn blocks_come_back_clean_and_keep_their_data() {
        let a = BigAlloc::new();
        unsafe {
            let l = Layout::from_size_align(100_000, 8).unwrap();
            let p = a.alloc(l);
            std::ptr::write_bytes(p, 7, 100_000);
            a.dealloc(p, l);
            let q = a.alloc_zeroed(l);
            assert_eq!(p, q);
            assert!((0..100_000).all(|i| *q.add(i) == 0));
            *q.add(99_999) = 9;
            // over to a bigger class, then below the smallest
            let r = a.realloc(q, l, 5_000_000);
            assert_eq!(*r.add(99_999), 9);
            let l2 = Layout::from_size_align(5_000_000, 8).unwrap();
            *r = 3;
            let s = a.realloc(r, l2, 100);
            assert_eq!(*s, 3);
            a.dealloc(s, Layout::from_size_align(100, 8).unwrap());
        }
    }
}
