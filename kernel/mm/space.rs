// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// space.rs — the memory of one program: the lower half of the addresses.
//
// The kernel never follows a pointer that a program gave it. It looks the address up
// in the tables, as the CPU would, and goes through its own mapping: so a pointer to
// the kernel is refused like any other the program has no right to.

use core::ops::Range;

use super::paging::{self, Access, Entry};
use super::pmm;
use crate::arch::entry;
use crate::elf::Elf;

const PAGE: u64 = 4096;
/// Address 0 stays empty, and so does the end: x86-64 has a hole after it, and
/// returning to an address in there is a fault of the kernel's.
const USABLE: Range<u64> = 0x1_0000..0x7FFF_0000_0000;
const STACK_SIZE: u64 = 64 * 1024;
/// 16 MiB, stack included.
const MAX_PAGES: usize = 4096;

pub struct Space {
    root: u64,
    pages: usize,
}

/// Why a program cannot start.
type Refusal = &'static str;

impl Space {
    fn new() -> Option<Self> {
        let root = paging::new_root()?;
        entry::share_kernel(root);
        Some(Space { root, pages: 0 })
    }

    pub fn root(&self) -> u64 {
        self.root
    }

    /// A new page at `at`, with `data` from byte `skip` on and zeroes elsewhere.
    fn add(&mut self, at: u64, access: Access, skip: usize, data: &[u8]) -> Result<(), Refusal> {
        if self.pages == MAX_PAGES {
            return Err("too big");
        }
        let frame = paging::new_table().ok_or("no memory left")?; // a frame of zeroes
        // SAFETY: just allocated, and mapped nowhere else yet.
        let bytes = unsafe { &mut *paging::frame(frame) };
        bytes[skip..skip + data.len()].copy_from_slice(data);
        if access == Access::UserCode {
            entry::publish_code(bytes);
        }
        if let Err(why) = paging::map(self.root, at, frame, access, false) {
            pmm::free_contig(frame, 1);
            return Err(why);
        }
        self.pages += 1;
        Ok(())
    }

    /// A program ready to start: its memory, where it begins, and its stack.
    pub fn load(elf: &Elf) -> Result<(Space, u64, u64), Refusal> {
        const MALFORMED: Refusal = "malformed";
        let mut space = Space::new().ok_or("no memory left")?;
        let mut entry_is_code = false;
        for segment in elf.segments() {
            let s = segment.ok_or(MALFORMED)?;
            let end = s.start + s.size; // checked by segments()
            if s.size == 0 {
                continue;
            }
            if s.start < USABLE.start || end > USABLE.end - 2 * STACK_SIZE {
                return Err("outside the memory of programs");
            }
            let access = match (s.write, s.execute) {
                (true, _) => Access::UserData,
                (_, true) => Access::UserCode,
                _ => Access::UserReadOnly,
            };
            entry_is_code |= s.execute && (s.start..end).contains(&elf.entry);
            for page in (s.start & !(PAGE - 1)..end).step_by(PAGE as usize) {
                // The part of the data that falls in this page.
                let skip = s.start.saturating_sub(page);
                let from = (page + skip - s.start).min(s.data.len() as u64);
                let to = (from + PAGE - skip).min(s.data.len() as u64);
                space.add(page, access, skip as usize, &s.data[from as usize..to as usize])?;
            }
        }
        if !entry_is_code {
            return Err(MALFORMED);
        }
        // Nothing below it, so that a stack too deep is a fault.
        for page in (USABLE.end - STACK_SIZE..USABLE.end).step_by(PAGE as usize) {
            space.add(page, Access::UserData, 0, &[])?;
        }
        entry::seal(space.root);
        Ok((space, elf.entry, USABLE.end))
    }

    /// Copies what the program has at `at`. False if part of it is not its own.
    pub fn read(&self, at: u64, into: &mut [u8]) -> bool {
        let Some(end) = at.checked_add(into.len() as u64) else { return false };
        if end > USABLE.end {
            return false;
        }
        let mut done = 0;
        while done < into.len() {
            let at = at + done as u64;
            let skip = (at % PAGE) as usize;
            let len = (PAGE as usize - skip).min(into.len() - done);
            let Some(Entry::Page { phys, user: true, .. }) = paging::lookup(self.root, at) else {
                return false;
            };
            // SAFETY: a page of the program, that is not running: it is asking us.
            let page = unsafe { &*paging::frame(phys) };
            into[done..done + len].copy_from_slice(&page[skip..skip + len]);
            done += len;
        }
        true
    }
}

impl Drop for Space {
    /// The CPU must not be using it any more.
    fn drop(&mut self) {
        paging::free_user(self.root);
    }
}
