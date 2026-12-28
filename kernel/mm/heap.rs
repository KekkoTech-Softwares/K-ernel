// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// heap.rs — the kernel's own dynamic memory: what Box, Vec and the rest of the
// alloc crate stand on.
//
// Up to 2 KiB, eight sizes, each a power of two with a list of free blocks:
// taking one and giving it back are a handful of instructions. Above that, whole
// frames straight from the physical memory manager.
//
// What was in a block stays there after it is freed: clear secrets before.

use core::alloc::{GlobalAlloc, Layout};
use core::ptr::null_mut;

use super::paging::{phys_to_virt, virt_to_phys};
use super::pmm::{self, FRAME_SIZE};
use crate::lock::Lock;

const SMALLEST: usize = 16; // a Link
const CLASSES: usize = 8; // 16 to 2048

/// At the start of every free block. The second word lets a write to memory that
/// was already freed show up here, instead of in whoever gets the block next. Not
/// every mistake is caught: only writes to these 16 bytes, and only a second free
/// that comes before somebody else gets the block.
#[repr(C)]
#[derive(Clone, Copy)]
struct Link {
    /// Address of the next free block, or 0.
    next: usize,
    /// !next
    check: usize,
}

impl Link {
    fn is_valid(self) -> bool {
        self.check == !self.next
    }
}

pub struct Heap {
    /// First free block of each size, or 0.
    // ponytail: frames cut into small blocks are never given back. Count the free
    // blocks per frame when a load that shrinks makes it matter.
    free: [usize; CLASSES],
}

/// Which list serves this layout, or None if it takes whole frames. Blocks are
/// aligned to their size, so a large alignment is a large size.
fn class(layout: Layout) -> Option<usize> {
    let size = layout.size().max(layout.align()).max(SMALLEST);
    let class = (size.checked_next_power_of_two()? / SMALLEST).trailing_zeros() as usize;
    (class < CLASSES).then_some(class)
}

fn frames(layout: Layout) -> usize {
    layout.size().div_ceil(FRAME_SIZE as usize)
}

impl Heap {
    pub const fn new() -> Self {
        Heap { free: [0; CLASSES] }
    }

    /// # Safety
    /// `block` is unused, large enough for `class`, and nobody else's.
    unsafe fn push(&mut self, class: usize, block: usize) {
        let next = self.free[class];
        // SAFETY: per the caller; 16 bytes, aligned to at least 16.
        unsafe { (block as *mut Link).write(Link { next, check: !next }) }
        self.free[class] = block;
    }

    /// Null when memory is over.
    pub fn take(&mut self, class: usize) -> *mut u8 {
        if self.free[class] == 0 {
            let frame = pmm::alloc_contig(1, 1).and_then(|f| phys_to_virt(f, FRAME_SIZE));
            let Some(frame) = frame else { return null_mut() };
            for offset in (0..FRAME_SIZE as usize).step_by(SMALLEST << class).rev() {
                // SAFETY: a piece of a frame we have just been given.
                unsafe { self.push(class, frame as usize + offset) }
            }
        }
        let block = self.free[class];
        // SAFETY: on the list, so it is a free block that starts with a Link.
        let link = unsafe { (block as *const Link).read() };
        assert!(link.is_valid(), "heap: {block:#x} was written after being freed");
        self.free[class] = link.next;
        // No longer a free block, and it must not look like one: give() would go
        // through the whole list to find out.
        // SAFETY: ours until we return.
        unsafe { (block as *mut Link).write(Link { next: 0, check: 0 }) }
        block as *mut u8
    }

    /// # Safety
    /// `block` comes from take(class), and is not used any more.
    pub unsafe fn give(&mut self, class: usize, block: *mut u8) -> Result<(), &'static str> {
        // Looks like a free block already? It may be a coincidence, so go and see.
        // SAFETY: at least 16 bytes, and ours again. Volatile, because the owner may
        // never have written them: any value will do, but it has to be a value.
        if unsafe { (block as *const Link).read_volatile() }.is_valid() {
            let mut at = self.free[class];
            while at != 0 {
                if at == block as usize {
                    return Err("double free");
                }
                // SAFETY: as in take().
                let link = unsafe { (at as *const Link).read() };
                if !link.is_valid() {
                    return Err("a free block was written");
                }
                at = link.next;
            }
        }
        // SAFETY: per the caller, and it is not on the list.
        unsafe { self.push(class, block as usize) }
        Ok(())
    }
}

struct KernelHeap(Lock<Heap>);

#[global_allocator]
static HEAP: KernelHeap = KernelHeap(Lock::new(Heap::new()));

// SAFETY: blocks do not overlap, are as large and as aligned as asked, and stay
// valid until freed. When there is no memory it returns null and does not unwind.
unsafe impl GlobalAlloc for KernelHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        match class(layout) {
            Some(class) => self.0.with(|heap| heap.take(class)),
            None => {
                let align = layout.align().div_ceil(FRAME_SIZE as usize);
                let size = frames(layout) as u64 * FRAME_SIZE;
                pmm::alloc_contig(frames(layout), align)
                    .and_then(|phys| phys_to_virt(phys, size))
                    .unwrap_or(null_mut())
            }
        }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        match class(layout) {
            // SAFETY: forwarded to the caller.
            Some(class) => {
                if let Err(why) = self.0.with(|heap| unsafe { heap.give(class, at) }) {
                    panic!("heap: free of {at:p}: {why}");
                }
            }
            None => pmm::free_contig(virt_to_phys(at), frames(layout)),
        }
    }
}
