//! The memory a mod's engine may hold (#1020): QuickJS asks [`Capped`] for every block it
//! allocates, and it refuses what would go past the mod's limit, noting that it did. QuickJS's
//! own limit is not used: it refuses before an allocator hears of it, and when not even the error
//! object finds room the mod's code sees `null` thrown, so only the refusal noted here says that
//! the mod ran out of memory.

use std::alloc::{self, Layout};
use std::cell::Cell;
use std::ptr;
use std::rc::Rc;

use rquickjs::allocator::Allocator;

/// Every block's alignment, as the system's `malloc` gives it.
const ALIGN: usize = 16;
/// The block's size, kept in front of it: one alignment, so what follows stays aligned.
const HEADER: usize = ALIGN;

/// What a runtime holds now, and whether a block was refused since [`Meter::start_pass`].
#[derive(Debug, Default)]
pub struct Meter {
    used: Cell<usize>,
    refused: Cell<bool>,
}

impl Meter {
    /// A call into the mod begins: what an earlier one was refused does not count for it.
    pub fn start_pass(&self) {
        self.refused.set(false);
    }

    /// A block was refused since the pass began.
    pub fn refused(&self) -> bool {
        self.refused.get()
    }

    /// The bytes held now, headers included.
    pub fn used(&self) -> usize {
        self.used.get()
    }

    fn refuse(&self) -> *mut u8 {
        self.refused.set(true);
        ptr::null_mut()
    }
}

/// The system's allocator, refusing past `limit` bytes in all.
pub struct Capped {
    limit: usize,
    meter: Rc<Meter>,
}

impl Capped {
    pub fn new(limit: usize, meter: Rc<Meter>) -> Capped {
        Capped { limit, meter }
    }

    /// A block of `size` bytes, zeroed or not; null when it would pass the limit.
    fn block(&mut self, size: usize, zeroed: bool) -> *mut u8 {
        let Some(total) = rounded(size).and_then(|s| s.checked_add(HEADER)) else {
            return self.meter.refuse();
        };
        let used = self.meter.used.get();
        if used.checked_add(total).is_none_or(|after| after > self.limit) {
            return self.meter.refuse();
        }
        let Ok(layout) = Layout::from_size_align(total, ALIGN) else {
            return self.meter.refuse();
        };
        // SAFETY: `layout` is never zero-sized (the header is part of it).
        let base =
            unsafe { if zeroed { alloc::alloc_zeroed(layout) } else { alloc::alloc(layout) } };
        if base.is_null() {
            return self.meter.refuse();
        }
        self.meter.used.set(used + total);
        // SAFETY: `base` holds `total >= HEADER` bytes, aligned for a `usize`.
        unsafe {
            base.cast::<usize>().write(total - HEADER);
            base.add(HEADER)
        }
    }
}

/// `size` rounded up to the alignment.
fn rounded(size: usize) -> Option<usize> {
    Some(size.checked_add(ALIGN - 1)? & !(ALIGN - 1))
}

/// The size a block of this allocator holds after its header.
///
/// # Safety
/// `ptr` is a block [`Capped`] gave and has not freed.
unsafe fn size_of_block(ptr: *mut u8) -> usize {
    unsafe { ptr.sub(HEADER).cast::<usize>().read() }
}

// SAFETY: every block is at least `size` bytes, aligned to 16, and `usable_size` reads back the
// size written in front of it.
unsafe impl Allocator for Capped {
    fn alloc(&mut self, size: usize) -> *mut u8 {
        self.block(size, false)
    }

    fn calloc(&mut self, count: usize, size: usize) -> *mut u8 {
        match count.checked_mul(size) {
            Some(size) => self.block(size, true),
            None => self.meter.refuse(),
        }
    }

    unsafe fn dealloc(&mut self, ptr: *mut u8) {
        if ptr.is_null() {
            return;
        }
        // SAFETY: the caller hands back a block of this allocator.
        unsafe {
            let total = size_of_block(ptr) + HEADER;
            self.meter.used.set(self.meter.used.get() - total);
            alloc::dealloc(ptr.sub(HEADER), Layout::from_size_align_unchecked(total, ALIGN));
        }
    }

    unsafe fn realloc(&mut self, ptr: *mut u8, new_size: usize) -> *mut u8 {
        if ptr.is_null() {
            return self.block(new_size, false);
        }
        // SAFETY: the caller hands in a block of this allocator.
        let old = unsafe { size_of_block(ptr) } + HEADER;
        let Some(total) = rounded(new_size).and_then(|s| s.checked_add(HEADER)) else {
            return self.meter.refuse();
        };
        let others = self.meter.used.get() - old;
        if others.checked_add(total).is_none_or(|after| after > self.limit) {
            return self.meter.refuse();
        }
        if Layout::from_size_align(total, ALIGN).is_err() {
            return self.meter.refuse();
        }
        // SAFETY: the old block was allocated with this layout; the new size is valid for it.
        let base = unsafe {
            alloc::realloc(ptr.sub(HEADER), Layout::from_size_align_unchecked(old, ALIGN), total)
        };
        if base.is_null() {
            // The old block stays as it was, as realloc leaves it.
            return self.meter.refuse();
        }
        self.meter.used.set(others + total);
        // SAFETY: `base` holds `total >= HEADER` bytes.
        unsafe {
            base.cast::<usize>().write(total - HEADER);
            base.add(HEADER)
        }
    }

    unsafe fn usable_size(ptr: *mut u8) -> usize {
        if ptr.is_null() {
            return 0;
        }
        // SAFETY: the caller hands in a block of this allocator.
        unsafe { size_of_block(ptr) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_counts_frees_and_refuses_past_its_limit() {
        let meter = Rc::new(Meter::default());
        let mut capped = Capped::new(1024, meter.clone());
        let a = capped.alloc(100);
        assert!(!a.is_null());
        assert_eq!(unsafe { Capped::usable_size(a) }, 112);
        assert_eq!(meter.used(), 112 + HEADER);
        assert!(!meter.refused());
        // Too large for what is left: refused, noted, the old block kept.
        assert!(capped.alloc(1024).is_null());
        assert!(meter.refused());
        let grown = unsafe { capped.realloc(a, 2000) };
        assert!(grown.is_null());
        assert_eq!(meter.used(), 112 + HEADER, "a refused realloc changed the count");
        let b = unsafe { capped.realloc(a, 500) };
        assert!(!b.is_null());
        assert_eq!(meter.used(), 512 + HEADER);
        let zeros = capped.calloc(4, 8);
        assert!(unsafe { std::slice::from_raw_parts(zeros, 32) }.iter().all(|&x| x == 0));
        assert!(capped.calloc(usize::MAX, 2).is_null(), "an overflowing size is refused");
        unsafe {
            capped.dealloc(b);
            capped.dealloc(zeros);
        }
        assert_eq!(meter.used(), 0);
        meter.start_pass();
        assert!(!meter.refused());
    }
}
