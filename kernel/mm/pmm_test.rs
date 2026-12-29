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
use crate::multiboot::{Framebuffer, Info, MemoryMap};

/// Writes one map record into `out`, returns how many bytes it took.
fn put(out: &mut [u8], base: u64, len: u64, kind: u32) -> usize {
    out[0..8].copy_from_slice(&base.to_le_bytes());
    out[8..16].copy_from_slice(&len.to_le_bytes());
    out[16..20].copy_from_slice(&kind.to_le_bytes());
    24
}

/// The list of tags the map comes in.
fn test_info() {
    let mut b = [0u8; 128];
    let word = |b: &mut [u8], at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    // One nobody knows, of 9 bytes: the next starts at a multiple of 8.
    [(0, 99), (4, 9), (16, 6), (20, 40), (24, 24)].iter().for_each(|&(at, v)| word(&mut b, at, v));
    put(&mut b[32..], 0x5000, 0x1000, 1);
    // 1024x768, at 3 GiB.
    let screen = [(56, 8), (60, 38), (64, 0xC000_0000), (72, 4096), (76, 1024), (80, 768)];
    screen.iter().for_each(|&(at, v)| word(&mut b, at, v));
    b[84..94].copy_from_slice(&[32, 1, 0, 0, 16, 8, 8, 8, 0, 8]);
    word(&mut b, 100, 8); // the end
    let map = Info::new(&b).memory_map().and_then(|mut m| m.next());
    kcheck!(map == Some(Ok(Region { base: 0x5000, len: 0x1000, available: true })));
    let fb = Framebuffer {
        base: 0xC000_0000, pitch: 4096, width: 1024, height: 768, red: 16, green: 8, blue: 0,
    };
    kcheck!(Info::new(&b).framebuffer() == Some(fb) && fb.range() == (0xC000_0000..0xC030_0000));
    kcheck!(Info::new(&b).acpi().is_none());

    // What cannot be drawn on: rows that overlap, text, 24 bits, too small, nowhere.
    for (at, v) in [(72, 4092), (84, 0x220), (84, 0x118), (76, 639), (80, 0), (64, 0), (68, 1 << 14)] {
        let mut bad = b;
        word(&mut bad, at, v);
        kcheck!(Info::new(&bad).framebuffer().is_none());
    }
    // Sizes that would never move on, or go too far; and cut anywhere.
    for size in [0, 7, 129, u32::MAX] {
        let mut bad = b;
        word(&mut bad, 4, size);
        kcheck!(Info::new(&bad).memory_map().is_none());
    }
    kcheck!((0..94).all(|cut| Info::new(&b[..cut]).framebuffer().is_none()));
}

fn test_map() {
    let mut b = [0u8; 64];
    let first = put(&mut b, 0x1000, 0x2000, 1) + 8; // longer than usual
    let used = first + put(&mut b[first..], 0x1_0000_0000, 0x1000, 2) + 8;

    let mut map = MemoryMap::new(&b[..used], 32);
    kcheck!(map.next() == Some(Ok(Region { base: 0x1000, len: 0x2000, available: true })));
    // Above 4 GiB: truncated to 32 bits this would become address 0.
    kcheck!(map.next() == Some(Ok(Region { base: 0x1_0000_0000, len: 0x1000, available: false })));
    kcheck!(map.next().is_none());

    // The last record is cut short: an error, then the end.
    let mut map = MemoryMap::new(&b[..used - 1], 32);
    kcheck!(map.next().is_some_and(|r| r.is_ok()));
    kcheck!(map.next() == Some(Err(())) && map.next().is_none());

    // size = 0 would loop forever, a huge one would leave the buffer.
    for size in [0, 23, 65, u32::MAX as usize] {
        let mut map = MemoryMap::new(&b, size);
        kcheck!(map.next() == Some(Err(())) && map.next().is_none());
        kcheck!(Pmm::new(&mut [0; 2], &mut [0; 2]).load(MemoryMap::new(&b, size)).is_err());
    }

    // Reserved first, available on top of it: the reservation still wins. The
    // lengths that overflow a u64 must saturate, not wrap.
    let first = put(&mut b, 0x2000, 0x1001, 2);
    let used = first + put(&mut b[first..], 1, u64::MAX, 1);
    let (mut free, mut owned) = ([0; 2], [0; 2]);
    let mut pmm = Pmm::new(&mut free, &mut owned);
    kcheck!(pmm.load(MemoryMap::new(&b[..used], 24)).is_ok());
    // 64 frames, minus frame 0 (partly RAM) and frames 2 and 3 (reserved).
    kcheck!(pmm.free_frames() == 61);
    kcheck!(pmm.has_free(61) && !pmm.has_free(62));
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
    let mut used = put(&mut b, 0, 0x5000, 1); // too short once 0-0x4000 is taken
    used += put(&mut b[used..], 0x10_0800, 0x10_0000, 1);
    used += put(&mut b[used..], 0x10_1000, 0x1001, 2);
    used += put(&mut b[used..], 0x1_0000_0000, 0x1000_0000, 1);
    let map = MemoryMap::new(&b[..used], 24);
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
    kcheck!(place(&MemoryMap::new(&b[..used - 1], 24), 0..1 << 32, |_| 1, &taken).is_err());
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
    test_info();
    test_map();
    test_bitmap();
    test_place();
    test_global();
}
