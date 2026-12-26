//! Rain's allocator: the system's, except for large blocks.
//!
//! macOS's own keeps large blocks after they are freed, in case they are
//! needed again, and goes on counting them as Rain's. After a few pictures
//! that is hundreds of megabytes, and asking for them back does nothing. So
//! large blocks come straight from the kernel, and go back there when freed.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    ptr,
};

/// Pictures are larger than this, and little else is. Asking the kernel costs
/// more than reusing a small block does.
const LARGE: usize = 1024 * 1024;
/// The kernel hands out whole pages of 16 KB, or 4 KB on Intel.
const PAGE: usize = 4096;

pub struct Allocator;

fn is_large(layout: Layout) -> bool {
    layout.size() >= LARGE && layout.align() <= PAGE
}

/// New pages, which are zero. Null if there are none, as Rust expects.
fn map(size: usize) -> *mut u8 {
    let (access, kind) = (libc::PROT_READ | libc::PROT_WRITE, libc::MAP_ANON | libc::MAP_PRIVATE);
    // SAFETY: this asks for new memory wherever there is room.
    let start = unsafe { libc::mmap(ptr::null_mut(), size, access, kind, -1, 0) };
    if start == libc::MAP_FAILED { ptr::null_mut() } else { start.cast() }
}

// SAFETY: a block's layout says where it came from, and callers give the same
// one to free it. Both sources meet the trait's demands by themselves.
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as the caller promised.
        if is_large(layout) { map(layout.size()) } else { unsafe { System.alloc(layout) } }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as the caller promised.
        if is_large(layout) { map(layout.size()) } else { unsafe { System.alloc_zeroed(layout) } }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if is_large(layout) {
            // SAFETY: the block came from `map` with this size.
            unsafe { libc::munmap(block.cast(), layout.size()) };
        } else {
            // SAFETY: the block came from the system's allocator.
            unsafe { System.dealloc(block, layout) };
        }
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: the caller promised a size that is valid with this alignment.
        let new = unsafe { Layout::from_size_align_unchecked(size, layout.align()) };
        if !is_large(layout) && !is_large(new) {
            // SAFETY: the block came from the system's allocator and stays there.
            return unsafe { System.realloc(block, layout, size) };
        }
        // SAFETY: both blocks are at least as long as what is copied, and the
        // old one is only freed once there is a new one.
        unsafe {
            let moved = self.alloc(new);
            if !moved.is_null() {
                ptr::copy_nonoverlapping(block, moved, layout.size().min(size));
                self.dealloc(block, layout);
            }
            moved
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_keep_their_contents_as_they_grow_and_shrink() {
        let sizes = [10, LARGE - 1, LARGE, LARGE * 3 + 5, LARGE + 1, 100, LARGE * 2, 1];
        let mut layout = Layout::from_size_align(8, 8).unwrap();
        // SAFETY: every access is within the size of the block at that point.
        unsafe {
            let mut block = Allocator.alloc(layout);
            block.write(7);
            for size in sizes {
                block = Allocator.realloc(block, layout, size);
                assert!(!block.is_null() && block.addr().is_multiple_of(8));
                layout = Layout::from_size_align(size, 8).unwrap();
                assert_eq!(block.read(), 7, "{size}");
                block.add(size - 1).write(7);
            }
            Allocator.dealloc(block, layout);

            let layout = Layout::from_size_align(LARGE * 2, 64).unwrap();
            let block = Allocator.alloc_zeroed(layout);
            assert!((0..LARGE * 2).step_by(1000).all(|at| block.add(at).read() == 0));
            Allocator.dealloc(block, layout);
        }
    }
}
