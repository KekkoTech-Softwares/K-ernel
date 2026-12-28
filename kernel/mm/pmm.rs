// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// pmm.rs — physical memory manager: a bitmap with one bit per 4 KiB frame.
//
// The C interface, with the contract of each function, is include/pmm.h.

use core::cell::UnsafeCell;
use core::ffi::{CStr, c_void};
use core::sync::atomic::{AtomicBool, Ordering};

use crate::kpanic;
use crate::multiboot::MemoryMap;

pub const FRAME_SIZE: u64 = 4096;

/// Below 1 MiB live the BIOS data, the video memory and the option ROMs, and
/// the map calls some of it available. Never handing it out also makes 0 free
/// to mean "no memory", and keeps a page there for the real-mode trampoline a
/// second CPU will need.
const LOW_MEMORY: u64 = 1024 * 1024;

/// `W` words of 32 frames each. Both bitmaps start at zero, which means "not
/// ours": memory nobody declared usable cannot be handed out by omission. It
/// also lets the real one live in .bss instead of inside the binary.
pub struct Pmm<const W: usize> {
    /// Can be handed out right now.
    free: [u32; W],
    /// Belongs to the allocator, whether free or in use. This is what tells a
    /// frame someone may give back from one that is simply reserved.
    owned: [u32; W],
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

impl<const W: usize> Pmm<W> {
    const FRAMES: usize = W * 32;

    pub const fn new() -> Self {
        Pmm { free: [0; W], owned: [0; W], hint: 0 }
    }

    /// Clamps to what the bitmap covers: RAM above that is ignored.
    fn frame_index(n: u64) -> usize {
        n.min(Self::FRAMES as u64) as usize
    }

    /// Rounds inwards: a frame only partly made of RAM is not a frame.
    pub fn add(&mut self, base: u64, len: u64) {
        let first = Self::frame_index(base.div_ceil(FRAME_SIZE));
        let end = Self::frame_index(base.saturating_add(len) / FRAME_SIZE);
        for f in first..end {
            set(&mut self.free, f, true);
            set(&mut self.owned, f, true);
        }
        self.hint = 0;
    }

    /// Rounds outwards: a frame even partly reserved is reserved.
    pub fn reserve(&mut self, base: u64, len: u64) {
        let first = Self::frame_index(base / FRAME_SIZE);
        let end = Self::frame_index(base.saturating_add(len).div_ceil(FRAME_SIZE));
        for f in first..end {
            set(&mut self.free, f, false);
            set(&mut self.owned, f, false);
        }
    }

    /// Everything available, then minus everything that is not: firmware maps
    /// do overlap, and where they do the reservation has to win whatever the
    /// order of the records.
    pub fn load(&mut self, map: MemoryMap) -> Result<(), ()> {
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
            let end = start.checked_add(count).filter(|&e| e <= Self::FRAMES)?;
            // From the top down: past the last frame in use, no window that
            // starts earlier can work either.
            match (start..end).rev().find(|&f| !get(&self.free, f)) {
                Some(busy) => start = self.next_free(busy + 1)?,
                None => break end,
            }
        };
        for f in start..end {
            set(&mut self.free, f, false);
        }
        self.hint = if start == lowest { end } else { lowest };
        Some(start)
    }

    /// All or nothing: every frame is checked before the first one changes.
    pub fn release(&mut self, base: u64, count: usize) -> Result<(), &'static CStr> {
        if !base.is_multiple_of(FRAME_SIZE) {
            return Err(c"unaligned address");
        }
        let first = Self::frame_index(base / FRAME_SIZE);
        let end = first
            .checked_add(count)
            .filter(|&e| count > 0 && e <= Self::FRAMES)
            .ok_or(c"bad range")?;
        for f in first..end {
            if !get(&self.owned, f) {
                return Err(c"frame is reserved");
            }
            if get(&self.free, f) {
                return Err(c"double free");
            }
        }
        for f in first..end {
            set(&mut self.free, f, true);
        }
        self.hint = self.hint.min(first);
        Ok(())
    }

    pub fn free_frames(&self) -> usize {
        self.free.iter().map(|w| w.count_ones() as usize).sum()
    }
}

// ponytail: fixed at 4 GiB of frames, all that i686 can address without PAE.
// 256 KiB of .bss; size it from the map when the kernel goes 64 bit.
const WORDS: usize = (1 << 20) / 32;

struct Global {
    busy: AtomicBool,
    pmm: UnsafeCell<Pmm<WORDS>>,
}

// SAFETY: pmm is only reached through with(), which lets one caller in.
unsafe impl Sync for Global {}

static PMM: Global = Global {
    busy: AtomicBool::new(false),
    pmm: UnsafeCell::new(Pmm::new()),
};

/// The only door to the global allocator. On one CPU, finding it busy means an
/// interrupt handler called in halfway through another call: waiting would
/// never end, so it panics.
// ponytail: becomes a real spinlock with interrupts off when SMP arrives.
fn with<R>(f: impl FnOnce(&mut Pmm<WORDS>) -> R) -> R {
    assert!(!PMM.busy.swap(true, Ordering::Acquire));
    // SAFETY: busy was clear and is now set, so this is the only reference.
    let result = f(unsafe { &mut *PMM.pmm.get() });
    PMM.busy.store(false, Ordering::Release);
    result
}

unsafe extern "C" {
    // Not variables: the linker script gives these two names an address.
    static kernel_start: u8;
    static kernel_end: u8;
}

/// The physical range of the kernel image, .bss and boot stack included.
pub fn kernel_image() -> (u64, u64) {
    ((&raw const kernel_start) as u64, (&raw const kernel_end) as u64)
}

/// # Safety
/// See `MemoryMap::from_info`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pmm_init(mb_info: *const c_void) {
    // SAFETY: forwarded to the caller, who checked the Multiboot magic.
    let Some(map) = (unsafe { MemoryMap::from_info(mb_info.cast()) }) else {
        // SAFETY: no arguments to match.
        unsafe { kpanic(c"pmm: the bootloader gave no usable memory map".as_ptr()) }
    };
    let loaded = with(|pmm| {
        pmm.load(map)?;
        let (start, end) = kernel_image();
        pmm.reserve(0, LOW_MEMORY);
        pmm.reserve(start, end - start);
        Ok::<(), ()>(())
    });
    if loaded.is_err() {
        // SAFETY: no arguments to match.
        unsafe { kpanic(c"pmm: malformed memory map".as_ptr()) }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pmm_alloc_contig(count: usize, align: usize) -> u64 {
    with(|pmm| pmm.alloc(count, align)).map_or(0, |frame| frame as u64 * FRAME_SIZE)
}

#[unsafe(no_mangle)]
pub extern "C" fn pmm_free_contig(base: u64, count: usize) {
    if let Err(why) = with(|pmm| pmm.release(base, count)) {
        // Two halves: kprintf has no 64-bit %x, and a bad address may well be
        // one that does not fit in 32 bits.
        let (high, low) = ((base >> 32) as u32, base as u32);
        // SAFETY: two unsigned ints and a NUL-terminated string, as the format
        // asks.
        unsafe { kpanic(c"pmm: free of 0x%08x%08x: %s".as_ptr(), high, low, why.as_ptr()) }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pmm_free_frames() -> usize {
    with(|pmm| pmm.free_frames())
}
