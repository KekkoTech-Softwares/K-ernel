// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// elf.rs — programs as the linker leaves them, read as untrusted input.
//
// Only what a program with nothing to relocate needs: where each piece goes, and
// what may be done with it.

use crate::arch;

const HEADER: usize = 64;
const PROGRAM_HEADER: usize = 56;
const MAX_SEGMENTS: usize = 16;
const LOAD: u32 = 1;

#[derive(Clone, Copy)]
pub struct Elf<'a> {
    pub entry: u64,
    bytes: &'a [u8],
    headers: &'a [u8],
}

/// A piece of the program: `data`, then zeroes up to `size`.
#[derive(Debug, PartialEq)]
pub struct Segment<'a> {
    pub start: u64,
    pub size: u64,
    pub data: &'a [u8],
    pub write: bool,
    pub execute: bool,
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

impl<'a> Elf<'a> {
    pub fn new(bytes: &'a [u8]) -> Option<Self> {
        // 64 bits, little endian, linked at fixed addresses, for this machine.
        let ours = bytes.len() >= HEADER
            && bytes.starts_with(b"\x7FELF\x02\x01")
            && u16_at(bytes, 16)? == 2
            && u16_at(bytes, 18)? == arch::ELF_MACHINE
            && u16_at(bytes, 54)? as usize == PROGRAM_HEADER;
        let count = u16_at(bytes, 56)? as usize;
        if !ours || count > MAX_SEGMENTS {
            return None;
        }
        let start = usize::try_from(u64_at(bytes, 32)?).ok()?;
        let headers = bytes.get(start..start.checked_add(count * PROGRAM_HEADER)?)?;
        Some(Elf { entry: u64_at(bytes, 24)?, bytes, headers })
    }

    /// `None` in place of one that does not hold together.
    pub fn segments(&self) -> impl Iterator<Item = Option<Segment<'a>>> + use<'a> {
        let bytes = self.bytes;
        let headers = self.headers.chunks_exact(PROGRAM_HEADER);
        headers.filter(|h| u32_at(h, 0) == Some(LOAD)).map(move |h| {
            let offset = usize::try_from(u64_at(h, 8)?).ok()?;
            let stored = usize::try_from(u64_at(h, 32)?).ok()?;
            let flags = u32_at(h, 4)?;
            let segment = Segment {
                start: u64_at(h, 16)?,
                size: u64_at(h, 40)?,
                data: bytes.get(offset..offset.checked_add(stored)?)?,
                write: flags & 2 != 0,
                execute: flags & 1 != 0,
            };
            segment.start.checked_add(segment.size)?;
            // More to copy than there is room for, or a page that could be written
            // and then executed.
            let wrong = stored as u64 > segment.size || segment.write && segment.execute;
            (!wrong).then_some(segment)
        })
    }
}
