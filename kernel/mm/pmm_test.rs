// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// pmm_test.rs — boot self tests for the allocator and the memory map parser.
//
// Most of it runs on a private 64-frame allocator: exhaustion and bad frees
// can be provoked there without touching the memory the kernel lives on.

use super::Region;
use super::paging::kernel_image;
use super::pmm::{FRAME_SIZE, Pmm, alloc_contig, free_contig, free_frames, place};
use crate::ktest::kcheck;
use crate::multiboot::MemoryMap;

/// Writes one map record into `out`, returns how many bytes it took.
fn put(out: &mut [u8], size: u32, base: u64, len: u64, kind: u32) -> usize {
    out[0..4].copy_from_slice(&size.to_le_bytes());
    out[4..12].copy_from_slice(&base.to_le_bytes());
    out[12..20].copy_from_slice(&len.to_le_bytes());
    out[20..24].copy_from_slice(&kind.to_le_bytes());
    size as usize + 4
}

fn test_map() {
    let mut b = [0u8; 64];
    let first = put(&mut b, 24, 0x1000, 0x2000, 1); // 4 bytes longer than usual
    let used = first + put(&mut b[first..], 20, 0x1_0000_0000, 0x1000, 2);

    let mut map = MemoryMap::new(&b[..used]);
    kcheck!(map.next() == Some(Ok(Region { base: 0x1000, len: 0x2000, available: true })));
    // Above 4 GiB: truncated to 32 bits this would become address 0.
    kcheck!(map.next() == Some(Ok(Region { base: 0x1_0000_0000, len: 0x1000, available: false })));
    kcheck!(map.next().is_none());

    // The last record is cut short: an error, then the end.
    let mut map = MemoryMap::new(&b[..used - 1]);
    kcheck!(map.next().is_some_and(|r| r.is_ok()));
    kcheck!(map.next() == Some(Err(())) && map.next().is_none());

    // size = 0 would loop forever, a huge one would leave the buffer.
    for size in [0u32, 19, 61, u32::MAX] {
        b[0..4].copy_from_slice(&size.to_le_bytes());
        let mut map = MemoryMap::new(&b);
        kcheck!(map.next() == Some(Err(())) && map.next().is_none());
        kcheck!(Pmm::new(&mut [0; 2], &mut [0; 2]).load(MemoryMap::new(&b)).is_err());
    }

    // Reserved first, available on top of it: the reservation still wins. The
    // lengths that overflow a u64 must saturate, not wrap.
    let first = put(&mut b, 20, 0x2000, 0x1001, 2);
    let used = first + put(&mut b[first..], 20, 1, u64::MAX, 1);
    let (mut free, mut owned) = ([0; 2], [0; 2]);
    let mut pmm = Pmm::new(&mut free, &mut owned);
    kcheck!(pmm.load(MemoryMap::new(&b[..used])).is_ok());
    // 64 frames, minus frame 0 (partly RAM) and frames 2 and 3 (reserved).
    kcheck!(pmm.free_frames() == 61);
    kcheck!(pmm.alloc(1, 1) == Some(1) && pmm.alloc(1, 1) == Some(4));
}

fn test_bitmap() {
    let (mut free, mut owned) = ([0; 2], [0; 2]);
    let mut pmm = Pmm::new(&mut free, &mut owned);
    kcheck!(pmm.alloc(1, 1).is_none()); // nothing declared, nothing given

    pmm.add(0, 64 * FRAME_SIZE);
    pmm.reserve(5 * FRAME_SIZE, 1);
    kcheck!(pmm.free_frames() == 63);

    // 0-4 is too short for 8, and the run has to cross a word boundary.
    kcheck!(pmm.alloc(8, 1) == Some(6));
    kcheck!(pmm.alloc(20, 1) == Some(14));
    kcheck!(pmm.alloc(8, 16) == Some(48));
    kcheck!(pmm.alloc(2, 1) == Some(0)); // the hole below was not forgotten
    kcheck!(pmm.alloc(65, 1).is_none() && pmm.alloc(usize::MAX, 1).is_none());

    kcheck!(pmm.release(6 * FRAME_SIZE, 8).is_ok());
    kcheck!(pmm.release(6 * FRAME_SIZE, 8) == Err("double free"));
    kcheck!(pmm.release(5 * FRAME_SIZE, 1) == Err("frame is reserved"));
    kcheck!(pmm.release(14 * FRAME_SIZE + 1, 1) == Err("unaligned address"));
    kcheck!(pmm.release(63 * FRAME_SIZE, 2) == Err("bad range"));
    kcheck!(pmm.release(0, 0) == Err("bad range"));
    kcheck!(pmm.release(u64::MAX - 4095, 1) == Err("bad range"));

    // Half good, half not: nothing changes.
    let before = pmm.free_frames();
    kcheck!(pmm.release(0, 3) == Err("double free") && pmm.free_frames() == before);

    while pmm.alloc(1, 1).is_some() {}
    kcheck!(pmm.free_frames() == 0);
    kcheck!(pmm.release(20 * FRAME_SIZE, 1).is_ok() && pmm.alloc(1, 1) == Some(20));
}

/// Where the bitmap goes, on a map with something in every wrong place.
fn test_place() {
    let mut b = [0u8; 96];
    let mut used = put(&mut b, 20, 0, 0x5000, 1); // too short once 0-0x4000 is taken
    used += put(&mut b[used..], 20, 0x10_0800, 0x10_0000, 1);
    used += put(&mut b[used..], 20, 0x10_1000, 0x1001, 2);
    used += put(&mut b[used..], 20, 0x1_0000_0000, 0x1000_0000, 1);
    let map = MemoryMap::new(&b[..used]);
    let taken = [0..0x4000, 0x10_4000..0x10_4001];

    // Past the reserved record, then past the second taken range.
    let found = place(&map, 0..1 << 32, |_| 0x2000, &taken);
    kcheck!(found == Ok((0x1_1000_0000, Some(0x10_5000))));
    // One page fits in what is left of the first region.
    kcheck!(place(&map, 0..1 << 32, |_| 0x1000, &taken).unwrap().1 == Some(0x4000));
    // Only the last region is big enough, and it is beyond the limit.
    kcheck!(place(&map, 0..1 << 32, |_| 0x20_0000, &taken).unwrap().1.is_none());
    kcheck!(place(&map, 0..1 << 33, |_| 0x20_0000, &taken).unwrap().1 == Some(1 << 32));
    // Nothing below the window either.
    kcheck!(place(&map, 0x11_0000..1 << 32, |_| 0x1000, &taken).unwrap().1 == Some(0x11_0000));
    kcheck!(place(&MemoryMap::new(&b[..used - 1]), 0..1 << 32, |_| 1, &taken).is_err());
}

/// The real allocator, on the real map.
fn test_global() {
    let (start, end) = (kernel_image().start, kernel_image().end);
    let before = free_frames();
    let (Some(one), Some(run)) = (alloc_contig(1, 1), alloc_contig(16, 16)) else {
        kcheck!(before < 17); // out of memory with memory left
        return;
    };

    kcheck!(one.is_multiple_of(FRAME_SIZE));
    kcheck!(one + FRAME_SIZE <= start || one >= end);
    kcheck!(run + 16 * FRAME_SIZE <= start || run >= end);
    // The literal and not the constant: the point is to notice if that changes.
    kcheck!(one >= 0x10_0000 && run >= 0x10_0000);
    kcheck!(run.is_multiple_of(16 * FRAME_SIZE));
    kcheck!(one < run || one >= run + 16 * FRAME_SIZE);
    kcheck!(free_frames() == before - 17);

    free_contig(one, 1);
    free_contig(run, 16);
    kcheck!(free_frames() == before);
}

pub fn run() {
    test_map();
    test_bitmap();
    test_place();
    test_global();
}
