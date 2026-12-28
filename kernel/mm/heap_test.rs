// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// heap_test.rs — boot self tests for the heap.

use alloc::alloc::{Layout, alloc, dealloc};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use super::heap::Heap;
use super::paging::virt_to_phys;
use super::pmm;
use crate::ktest::kcheck;

/// A heap of our own, with one frame cut into two blocks of 2 KiB.
fn test_lists() {
    let mut heap = Heap::new();
    let a = heap.take(7);
    let b = heap.take(7);
    kcheck!(!a.is_null() && b as usize == a as usize + 2048);
    // SAFETY: both come from take(), and nobody reads them. The writes are inside
    // them, or are the mistakes to be caught.
    unsafe {
        // A block in use does not look free, even if nobody has written it.
        let [next, check] = (a as *const [usize; 2]).read();
        kcheck!(check != !next);
        a.write_bytes(0xAA, 2048);
        b.write_bytes(0xBB, 2048);
        kcheck!(heap.give(7, a).is_ok());
        kcheck!(heap.give(7, a) == Err("double free"));
        kcheck!(heap.give(7, b).is_ok());
        kcheck!(heap.give(7, a) == Err("double free")); // not only the last one
        kcheck!(heap.take(7) == b && heap.take(7) == a);

        // Contents that look like a free block, by chance: not a double free.
        (a as *mut [usize; 2]).write([0, usize::MAX]);
        kcheck!(heap.give(7, a).is_ok());
        // Written after being freed.
        a.write_bytes(0x55, 8);
        (b as *mut [usize; 2]).write([0, usize::MAX]);
        kcheck!(heap.give(7, b) == Err("a free block was written"));
    }
    pmm::free_contig(virt_to_phys(a), 1);
}

fn test_layouts() {
    for (size, align) in [(1, 1), (16, 8), (17, 1), (8, 256), (2048, 2048), (2049, 1), (1, 4096), (9000, 16384)] {
        let layout = Layout::from_size_align(size, align).unwrap();
        // SAFETY: not empty; freed with the same layout.
        unsafe {
            // Three at once: the first of a frame is aligned to anything.
            let blocks = [alloc(layout), alloc(layout), alloc(layout)];
            kcheck!(blocks.iter().all(|b| !b.is_null() && (*b as usize).is_multiple_of(align)));
            for block in blocks {
                block.write_bytes(0xCC, size);
                dealloc(block, layout);
            }
        }
    }
}

fn test_collections() {
    let boxed = Box::new([7u64; 32]);
    kcheck!(boxed.iter().sum::<u64>() == 224);

    let mut text = String::new();
    kcheck!(write!(text, "{}-{:?}", 42, Some(1)).is_ok() && text == "42-Some(1)");

    let map: BTreeMap<u32, u32> = (0..500).map(|i| (i * 7 % 500, i)).collect();
    kcheck!(map.len() == 500 && map.keys().copied().eq(0..500));

    // Large ones are frames, and they all come back.
    let before = pmm::free_frames();
    let large: Vec<u8> = alloc::vec![0x5A; 1 << 20];
    kcheck!(pmm::free_frames() == before - 256);
    kcheck!(large.iter().all(|&b| b == 0x5A));
    drop(large);
    kcheck!(pmm::free_frames() == before);

    // More than there is: an error to handle, not a crash.
    kcheck!(Vec::<u8>::new().try_reserve_exact(1 << 45).is_err());
}

/// Many blocks of every size, taken and freed in no order: each keeps its own
/// contents, so no two of them overlap.
fn test_churn() {
    let mut slots: [Option<Vec<u8>>; 64] = [const { None }; 64];
    let mut random = 0x2545_F491u32;
    let mut intact = true;
    for round in 0..4000u32 {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        let index = random as usize % 64;
        if let Some(old) = slots[index].take() {
            intact &= old.iter().all(|&b| b == old[0]);
        } else {
            let size = 1 + (random >> 8) as usize % (16 << (random >> 28));
            slots[index] = Some(alloc::vec![round as u8; size.min(5000)]);
        }
    }
    intact &= slots.iter().flatten().all(|v| v.iter().all(|&b| b == v[0]));
    kcheck!(intact);
}

pub fn run() {
    test_lists();
    test_layouts();
    test_collections();
    test_churn();
}
