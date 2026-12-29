// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// pmm.rs — physical memory manager: a bitmap with one bit per 4 KiB frame.
//
// It can be called from anywhere, interrupt handlers included. A long search
// keeps interrupts off: ask for many frames at boot, not in a hurry.

use core::ops::Range;
use core::sync::atomic::{AtomicUsize, Ordering};

use super::paging::{kernel_image, phys_to_virt};
use super::RegionMap;
use crate::arch;
use crate::lock::Lock;

pub const FRAME_SIZE: u64 = 4096;

/// On a PC, below 1 MiB live the BIOS data, the video memory and the option ROMs, and
/// the map calls some of it available. Never handing it out also keeps a page
/// there for the real-mode trampoline a second CPU will need.
const LOW_MEMORY: u64 = 1024 * 1024;

/// Two bitmaps of the same length, 32 frames per word. They start at zero, which
/// means "not ours": memory nobody declared usable cannot be handed out by
/// omission.
pub struct Pmm<'a> {
    /// Can be handed out right now.
    free: &'a mut [u32],
    /// Belongs to the allocator, whether free or in use. This is what tells a
    /// frame someone may give back from one that is simply reserved.
    owned: &'a mut [u32],
    /// No frame below this one is free.
    hint: usize,
}

fn get(map: &[u32], frame: usize) -> bool {
    map[frame / 32] & (1 << (frame % 32)) != 0
}

fn set(map: &mut [u32], frame: usize, value: bool) {
    let bit = 1 << (frame % 32);
    if value {
        map[frame / 32] |= bit;
    } else {
        map[frame / 32] &= !bit;
    }
}

/// Whole words where it can: a server has hundreds of millions of frames.
fn set_range(map: &mut [u32], mut frame: usize, end: usize, value: bool) {
    while frame < end {
        if frame.is_multiple_of(32) && end - frame >= 32 {
            map[frame / 32] = if value { u32::MAX } else { 0 };
            frame += 32;
        } else {
            set(map, frame, value);
            frame += 1;
        }
    }
}

impl<'a> Pmm<'a> {
    /// Both full of zeroes, and equally long.
    pub const fn new(free: &'a mut [u32], owned: &'a mut [u32]) -> Self {
        assert!(free.len() == owned.len());
        Pmm { free, owned, hint: 0 }
    }

    fn frames(&self) -> usize {
        self.free.len() * 32
    }

    /// Clamps to what the bitmap covers: RAM above that is ignored.
    fn frame_index(&self, n: u64) -> usize {
        n.min(self.frames() as u64) as usize
    }

    /// Rounds inwards: a frame only partly made of RAM is not a frame.
    pub fn add(&mut self, base: u64, len: u64) {
        let first = self.frame_index(base.div_ceil(FRAME_SIZE));
        let end = self.frame_index(base.saturating_add(len) / FRAME_SIZE);
        set_range(self.free, first, end, true);
        set_range(self.owned, first, end, true);
        self.hint = 0;
    }

    /// Rounds outwards: a frame even partly reserved is reserved.
    pub fn reserve(&mut self, base: u64, len: u64) {
        let first = self.frame_index(base / FRAME_SIZE);
        let end = self.frame_index(base.saturating_add(len).div_ceil(FRAME_SIZE));
        set_range(self.free, first, end, false);
        set_range(self.owned, first, end, false);
    }

    /// Everything available, then minus everything that is not: firmware maps
    /// do overlap, and where they do the reservation has to win whatever the
    /// order of the records.
    pub fn load(&mut self, map: impl RegionMap) -> Result<(), ()> {
        for region in map.clone() {
            let r = region?;
            if r.available {
                self.add(r.base, r.len);
            }
        }
        for region in map {
            let r = region?;
            if !r.available {
                self.reserve(r.base, r.len);
            }
        }
        Ok(())
    }

    /// First free frame from `from` on, 32 at a time where none is.
    fn next_free(&self, from: usize) -> Option<usize> {
        let mut word = from / 32;
        let mut bits = self.free.get(word)? & (u32::MAX << (from % 32));
        while bits == 0 {
            word += 1;
            bits = *self.free.get(word)?;
        }
        Some(word * 32 + bits.trailing_zeros() as usize)
    }

    /// First fit. Returns the index of the first frame.
    // ponytail: linear scan, O(frames * count) at worst on fragmented memory.
    // One frame at a time is quick thanks to hint; a buddy allocator when
    // large runs become frequent.
    pub fn alloc(&mut self, count: usize, align: usize) -> Option<usize> {
        assert!(count > 0 && align.is_power_of_two());

        let lowest = self.next_free(self.hint)?;
        let mut start = lowest;
        let end = loop {
            start = start.checked_next_multiple_of(align)?;
            let end = start.checked_add(count).filter(|&e| e <= self.frames())?;
            // From the top down: past the last frame in use, no window that
            // starts earlier can work either.
            match (start..end).rev().find(|&f| !get(self.free, f)) {
                Some(busy) => start = self.next_free(busy + 1)?,
                None => break end,
            }
        };
        set_range(self.free, start, end, false);
        self.hint = if start == lowest { end } else { lowest };
        Some(start)
    }

    /// All or nothing: every frame is checked before the first one changes.
    pub fn release(&mut self, base: u64, count: usize) -> Result<(), &'static str> {
        if !base.is_multiple_of(FRAME_SIZE) {
            return Err("unaligned address");
        }
        let first = self.frame_index(base / FRAME_SIZE);
        let end = first
            .checked_add(count)
            .filter(|&e| count > 0 && e <= self.frames())
            .ok_or("bad range")?;
        for f in first..end {
            if !get(self.owned, f) {
                return Err("frame is reserved");
            }
            if get(self.free, f) {
                return Err("double free");
            }
        }
        set_range(self.free, first, end, true);
        self.hint = self.hint.min(first);
        Ok(())
    }

    pub fn free_frames(&self) -> usize {
        self.free.iter().map(|w| w.count_ones() as usize).sum()
    }

    /// Is any part of this RAM that we give out?
    pub fn owns(&self, base: u64, len: u64) -> bool {
        let first = self.frame_index(base / FRAME_SIZE);
        let end = self.frame_index(base.saturating_add(len).div_ceil(FRAME_SIZE));
        (first..end).any(|f| get(self.owned, f))
    }

    /// Are there at least `count`? Without counting them all.
    pub fn has_free(&self, count: usize) -> bool {
        let mut found = 0;
        self.free[self.hint / 32..].iter().any(|w| {
            found += w.count_ones() as usize;
            found >= count
        })
    }
}

/// Where RAM ends, and where `size(end)` bytes fit without stepping on anything:
/// inside one available region and `window`, clear of `taken` and of whatever
/// the map calls reserved.
pub fn place(
    map: &impl RegionMap,
    window: Range<u64>,
    size: impl Fn(u64) -> u64,
    taken: &[Range<u64>],
) -> Result<(u64, Option<u64>), ()> {
    let mut ram_end = 0;
    for region in map.clone() {
        let r = region?;
        if r.available {
            ram_end = ram_end.max(r.base.saturating_add(r.len));
        }
    }
    let ram_end = ram_end.min(arch::phys_limit());
    let size = size(ram_end);

    // Past every obstacle, and again until none is in the way. The address only
    // goes up, so it ends.
    let clear = |mut at: u64| loop {
        let end = at.checked_add(size)?;
        let reserved = map.clone().flatten().filter(|r| !r.available);
        let obstacle = reserved
            .map(|r| r.base..r.base.saturating_add(r.len))
            .chain(taken.iter().cloned())
            .find(|o| o.start < end && at < o.end);
        match obstacle {
            Some(o) => at = o.end.checked_next_multiple_of(FRAME_SIZE)?,
            None => return Some(at),
        }
    };
    let place = map.clone().flatten().filter(|r| r.available).find_map(|r| {
        let at = clear(r.base.max(window.start).checked_next_multiple_of(FRAME_SIZE)?)?;
        let end = r.base.saturating_add(r.len).min(window.end);
        (at.checked_add(size)? <= end).then_some(at)
    });
    Ok((ram_end, place))
}

static TOTAL: AtomicUsize = AtomicUsize::new(0);

/// Nothing to give before init().
static PMM: Lock<Pmm<'static>> = Lock::new(Pmm::new(&mut [], &mut []));

/// RAM the kernel uses without having asked for it: itself, the map, the bitmaps.
static OURS: Lock<[Range<u64>; 3]> = Lock::new([const { 0..0 }; 3]);

/// Takes ownership of the RAM the map describes, and returns where it ends. Once,
/// at boot. A map that does not hold together panics: guessing which RAM exists
/// is worse than not booting. The range the map itself is in stays reserved.
///
/// # Safety
/// What the map calls available is RAM, and nobody else is using it.
pub unsafe fn init(map: impl RegionMap, map_bytes: Range<u64>) -> u64 {
    let kernel = kernel_image();

    // The bitmaps take 64 KiB per GiB, and there is no allocator yet to ask.
    let words = |ram_end: u64| (ram_end / FRAME_SIZE).div_ceil(32);
    let taken = [0..LOW_MEMORY, kernel.clone(), map_bytes.clone()];
    let (ram_end, place) = place(&map, 0..arch::BOOT_MAPPED, |end| words(end) * 8, &taken)
        .expect("pmm: malformed memory map");
    let place = place.expect("pmm: no room for the bitmap");
    let words = words(ram_end) as usize;
    let bytes = words as u64 * 8;
    let bitmap = phys_to_virt(place, bytes).expect("pmm: bitmap out of reach").cast::<u32>();
    arch::flush_cache(bitmap.cast(), bytes);
    // SAFETY: page aligned, RAM, mapped, and used by nobody: that is what place()
    // looked for. Two halves that do not overlap, reserved below for good.
    let (free, owned) = unsafe {
        bitmap.write_bytes(0, words * 2);
        (
            core::slice::from_raw_parts_mut(bitmap, words),
            core::slice::from_raw_parts_mut(bitmap.add(words), words),
        )
    };

    OURS.with(|ours| *ours = [kernel.clone(), map_bytes.clone(), place..place + bytes]);
    PMM.with(|pmm| {
        *pmm = Pmm::new(free, owned);
        pmm.load(map).expect("pmm: malformed memory map");
        for r in taken.iter().chain([&(place..place + bytes)]) {
            pmm.reserve(r.start, r.end - r.start);
        }
        TOTAL.store(pmm.free_frames(), Ordering::Relaxed);
    });
    ram_end
}

/// The physical address of `count` consecutive frames, the first one aligned to
/// `align` frames (a power of two). The content is whatever was there before:
/// clear it before anyone less privileged can see it.
pub fn alloc_contig(count: usize, align: usize) -> Option<u64> {
    PMM.with(|pmm| pmm.alloc(count, align)).map(|frame| frame as u64 * FRAME_SIZE)
}

/// Gives frames back. A double free, an unaligned address or a frame that was
/// never the allocator's panics here, where the culprit is still on the stack.
pub fn free_contig(base: u64, count: usize) {
    if let Err(why) = PMM.with(|pmm| pmm.release(base, count)) {
        panic!("pmm: free of {base:#x}: {why}");
    }
}

/// What was free when the kernel started: what there is to give.
pub fn total_kib() -> u64 {
    TOTAL.load(Ordering::Relaxed) as u64 * FRAME_SIZE / 1024
}

pub fn free_kib() -> u64 {
    free_frames() as u64 * FRAME_SIZE / 1024
}

pub fn free_frames() -> usize {
    PMM.with(|pmm| pmm.free_frames())
}

/// Is any of this memory in use by the kernel, or for it to give out?
pub fn is_taken(base: u64, len: u64) -> bool {
    let end = base.saturating_add(len);
    let ours = OURS.with(|o| o.iter().any(|r| base < r.end && r.start < end));
    ours || base < LOW_MEMORY || PMM.with(|pmm| pmm.owns(base, len))
}

pub fn has_free(count: usize) -> bool {
    PMM.with(|pmm| pmm.has_free(count))
}
