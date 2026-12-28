// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// multiboot.rs — the memory map GRUB leaves behind, read as untrusted input.

/// `flags` bit 6: mmap_length and mmap_addr are valid.
const FLAG_MMAP: u32 = 1 << 6;
/// Region type 1 is the only one that means "ordinary RAM, take it".
const TYPE_AVAILABLE: u32 = 1;
/// Real maps are a few hundred bytes. Past this it is garbage, not a map.
const MAX_MAP_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, PartialEq)]
pub struct Region {
    pub base: u64,
    pub len: u64,
    pub available: bool,
}

/// Walks the map. Yields `Err` once, then stops, at the first record that does
/// not fit in the buffer.
#[derive(Clone)]
pub struct MemoryMap<'a>(&'a [u8]);

impl<'a> MemoryMap<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        MemoryMap(bytes)
    }

    /// Finds the map from the pointer the bootloader left in ebx.
    ///
    /// # Safety
    /// `info` must come from a Multiboot bootloader (magic already checked),
    /// and what it points to must not be written while the map is in use.
    pub unsafe fn from_info(info: *const u32) -> Option<MemoryMap<'static>> {
        if info.is_null() || !info.is_aligned() {
            return None;
        }
        // Offsets 0, 44 and 48 of the Multiboot 1 information structure.
        // SAFETY: the caller vouches for the pointer; flags is always present,
        // the other two are read only once it says they are.
        let (len, addr) = unsafe {
            if info.read() & FLAG_MMAP == 0 {
                return None;
            }
            (info.add(11).read() as usize, info.add(12).read() as usize)
        };
        if addr == 0 || len == 0 || len > MAX_MAP_BYTES || addr.checked_add(len).is_none() {
            return None;
        }
        // SAFETY: non-null, bounded, does not wrap; u8 has no alignment.
        Some(MemoryMap(unsafe {
            core::slice::from_raw_parts(addr as *const u8, len)
        }))
    }
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

/// One record: size (of what follows, itself excluded), base, length, type.
/// size may be larger than 20, never smaller. Returns the rest of the buffer.
fn record(b: &[u8]) -> Option<(Region, &[u8])> {
    let size = u32_at(b, 0)? as usize;
    if size < 20 {
        return None;
    }
    let region = Region {
        base: u64_at(b, 4)?,
        len: u64_at(b, 12)?,
        available: u32_at(b, 20)? == TYPE_AVAILABLE,
    };
    Some((region, b.get(size.checked_add(4)?..)?))
}

impl Iterator for MemoryMap<'_> {
    type Item = Result<Region, ()>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.0.is_empty() {
            return None;
        }
        let parsed = record(self.0);
        self.0 = parsed.map_or(&[], |(_, rest)| rest);
        Some(parsed.map(|(region, _)| region).ok_or(()))
    }
}
