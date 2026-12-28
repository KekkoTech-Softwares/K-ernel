// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// multiboot.rs — what GRUB leaves behind (Multiboot 2), read as untrusted input: a
// list of tags, each with a type and a size.

use core::ops::Range;

use crate::mm::{Region, paging::phys_to_virt};

const TAG_END: u32 = 0;
const TAG_MEMORY_MAP: u32 = 6;
const TAG_FRAMEBUFFER: u32 = 8;
const TAG_ACPI_OLD: u32 = 14;
const TAG_ACPI_NEW: u32 = 15;
/// Region type 1 is the only one that means "ordinary RAM, take it".
const TYPE_AVAILABLE: u32 = 1;
/// A few KiB, on real machines. Past this it is garbage.
const MAX_BYTES: usize = 1 << 20;

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

#[derive(Clone, Copy)]
pub struct Info<'a>(&'a [u8]);

impl<'a> Info<'a> {
    pub fn new(tags: &'a [u8]) -> Self {
        Info(tags)
    }

    /// Finds it from the physical address the bootloader left in ebx.
    ///
    /// # Safety
    /// `at` must come from a Multiboot 2 bootloader (magic already checked), and what
    /// it points to must not be written while in use: the physical range to stay away
    /// from is the second thing returned.
    pub unsafe fn from_address(at: u64) -> Option<(Info<'static>, Range<u64>)> {
        if at == 0 || !at.is_multiple_of(8) {
            return None;
        }
        // SAFETY: the caller vouches for the pointer; the size comes first.
        let len = unsafe { phys_to_virt(at, 8)?.cast::<u32>().read() } as usize;
        if !(16..=MAX_BYTES).contains(&len) {
            return None;
        }
        let start = phys_to_virt(at, len as u64)?;
        // SAFETY: bounded and mapped; u8 has no alignment.
        let bytes = unsafe { core::slice::from_raw_parts(start, len) };
        Some((Info(&bytes[8..]), at..at + len as u64))
    }

    /// The first tag of a type, its own header included.
    fn tag(&self, wanted: u32) -> Option<&'a [u8]> {
        let mut rest = self.0;
        loop {
            let (kind, size) = (u32_at(rest, 0)?, u32_at(rest, 4)? as usize);
            if kind == TAG_END || size < 8 {
                return None;
            }
            let tag = rest.get(..size)?;
            if kind == wanted {
                return Some(tag);
            }
            rest = rest.get(size.checked_next_multiple_of(8)?..)?;
        }
    }

    pub fn memory_map(&self) -> Option<MemoryMap<'a>> {
        let tag = self.tag(TAG_MEMORY_MAP)?;
        let entry = u32_at(tag, 8)? as usize;
        tag.get(16..).filter(|entries| !entries.is_empty()).map(|e| MemoryMap::new(e, entry))
    }

    /// The root of the ACPI tables, copied here from wherever it was.
    pub fn acpi(&self) -> Option<&'a [u8]> {
        self.tag(TAG_ACPI_NEW).or_else(|| self.tag(TAG_ACPI_OLD))?.get(8..)
    }

    /// The screen, if it is made of pixels and of the kind we can draw on.
    pub fn framebuffer(&self) -> Option<Framebuffer> {
        let tag = self.tag(TAG_FRAMEBUFFER)?;
        let bytes: &[u8; 38] = tag.first_chunk()?;
        let fb = Framebuffer {
            base: u64_at(bytes, 8)?,
            pitch: u32_at(bytes, 16)? as usize,
            width: u32_at(bytes, 20)? as usize,
            height: u32_at(bytes, 24)? as usize,
            red: bytes[32],
            green: bytes[34],
            blue: bytes[36],
        };
        // Direct colour, four bytes for each pixel, one for each of the three.
        let format = bytes[28] == 32 && bytes[29] == 1 && [bytes[33], bytes[35], bytes[37]] == [8; 3];
        let sane = (640..=16384).contains(&fb.width)
            && (400..=16384).contains(&fb.height)
            && fb.pitch >= fb.width * 4
            && fb.pitch <= 1 << 18
            && fb.pitch.is_multiple_of(4)
            && fb.base != 0
            && fb.base.is_multiple_of(4096)
            && fb.base < 1 << 46
            && [fb.red, fb.green, fb.blue].iter().all(|&shift| shift <= 24);
        (format && sane).then_some(fb)
    }
}

/// Pixels in memory, four bytes each.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Framebuffer {
    pub base: u64,
    /// Bytes from a row to the next.
    pub pitch: usize,
    pub width: usize,
    pub height: usize,
    /// Where each colour starts, in bits.
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

impl Framebuffer {
    /// Whole pages.
    pub fn range(&self) -> Range<u64> {
        let len = (self.pitch * self.height) as u64;
        self.base..self.base + len.next_multiple_of(4096)
    }
}

/// Walks the map. Yields `Err` once, then stops, at the first record that does
/// not fit in the buffer.
#[derive(Clone)]
pub struct MemoryMap<'a> {
    bytes: &'a [u8],
    entry: usize,
}

impl<'a> MemoryMap<'a> {
    /// `entry`: the size of a record. It may be larger than 24, never smaller.
    pub fn new(bytes: &'a [u8], entry: usize) -> Self {
        MemoryMap { bytes, entry }
    }

    /// One record: base, length, type.
    fn record(&self) -> Option<(Region, &'a [u8])> {
        if self.entry < 24 {
            return None;
        }
        let (record, rest) = self.bytes.split_at_checked(self.entry)?;
        let region = Region {
            base: u64_at(record, 0)?,
            len: u64_at(record, 8)?,
            available: u32_at(record, 16)? == TYPE_AVAILABLE,
        };
        Some((region, rest))
    }
}

impl Iterator for MemoryMap<'_> {
    type Item = Result<Region, ()>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.bytes.is_empty() {
            return None;
        }
        let parsed = self.record();
        self.bytes = parsed.map_or(&[], |(_, rest)| rest);
        Some(parsed.map(|(region, _)| region).ok_or(()))
    }
}
