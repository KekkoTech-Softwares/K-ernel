// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// paging.rs — the kernel's own page tables, which replace the ones of boot.s.
//
// Two mappings and nothing else: the kernel image, each section with the
// permissions it needs, and all of physical memory at DIRECT_MAP. No page is
// ever writable and executable at once, whichever address it is reached from.
// No entry has the U/S bit: ring 3 sees none of this.

use core::arch::asm;
use core::arch::x86_64::__cpuid;
use core::sync::atomic::Ordering;

use super::{DIRECT_MAP, DIRECT_MAP_SIZE, KERNEL_BASE, gdt, kernel_image, phys_to_virt};
use crate::mm::pmm;

const PRESENT: u64 = 1 << 0;
const WRITE: u64 = 1 << 1;
const HUGE: u64 = 1 << 7; // in a page directory: 2 MiB, no table below
const NO_EXECUTE: u64 = 1 << 63;
const ADDRESS: u64 = 0x000F_FFFF_FFFF_F000;

const PAGE: u64 = 4096;
const HUGE_PAGE: u64 = 2 << 20;

type Table = [u64; 512];

unsafe extern "C" {
    static text_start: u8;
    static rodata_start: u8;
    static data_start: u8;
}

/// Where .text, .rodata and .data start, as the linker placed them.
pub fn sections() -> (u64, u64, u64) {
    (
        (&raw const text_start) as u64,
        (&raw const rodata_start) as u64,
        (&raw const data_start) as u64,
    )
}

/// First physical address the kernel will never use: past what the CPU can
/// address, or past the 64 TiB set aside for the direct map.
pub fn phys_limit() -> u64 {
    // Leaf 0x80000008 is there on every CPU with long mode.
    let bits = __cpuid(0x8000_0008).eax & 0xFF;
    1 << bits.clamp(32, 46)
}

fn table(phys: u64) -> *mut Table {
    phys_to_virt(phys, PAGE).expect("paging: table out of reach").cast()
}

fn new_table() -> u64 {
    let phys = pmm::alloc_contig(1, 1).expect("paging: no memory for the page tables");
    // SAFETY: a whole frame, just allocated: nobody else has it.
    unsafe { table(phys).write([0; 512]) }
    phys
}

/// Maps one page, 2 MiB if `flags` has HUGE and 4 KiB otherwise, creating the
/// tables on the way. Mapping something twice is a bug, and panics.
fn map(root: u64, virt: u64, phys: u64, flags: u64) {
    let (size, last) = if flags & HUGE != 0 { (HUGE_PAGE, 21) } else { (PAGE, 12) };
    assert!(virt.is_multiple_of(size) && phys.is_multiple_of(size));
    let mut current = root;
    let mut shift = 39;
    loop {
        // SAFETY: `current` is a table of the tree being built, not yet in use
        // by the CPU, and only this function touches it.
        let entry = unsafe { &mut (*table(current))[(virt >> shift) as usize % 512] };
        if shift == last {
            assert!(*entry == 0, "paging: {virt:#x} is already mapped");
            *entry = phys | flags | PRESENT;
            return;
        }
        if *entry == 0 {
            // Everything allowed here: the last level is the one that decides.
            *entry = new_table() | PRESENT | WRITE;
        }
        assert!(*entry & HUGE == 0, "paging: {virt:#x} is inside a large page");
        current = *entry & ADDRESS;
        shift -= 9;
    }
}

/// Builds the tables and moves to them. Once, at boot, after the PMM: `ram_end`
/// is where RAM ends.
pub fn init(ram_end: u64) {
    let root = new_table();
    let (text, rodata, data) = sections();
    let (image_start, image_end) = kernel_image();

    // The image. The pages below the stacks stay out: running past the end of a
    // stack has to fault, not to overwrite whatever comes before it.
    let guards = gdt::stack_guards();
    for virt in (text..image_end + KERNEL_BASE).step_by(PAGE as usize) {
        let flags = match virt {
            v if guards.contains(&v) => continue,
            v if v < rodata => 0,
            v if v < data => NO_EXECUTE,
            _ => NO_EXECUTE | WRITE,
        };
        map(root, virt, virt - KERNEL_BASE, flags);
    }

    // Physical memory. At least 4 GiB, because device registers live below that.
    // The code and the constants are in here too, and must not be writable by
    // this road either: where they are, small pages.
    // ponytail: 2 MiB pages also where the CPU could do 1 GiB. Fewer TLB misses
    // with those; worth it when there is a load to measure.
    let read_only = image_start..data - KERNEL_BASE;
    let end = ram_end.max(4 << 30).next_multiple_of(HUGE_PAGE);
    for phys in (0..end).step_by(HUGE_PAGE as usize) {
        if phys >= read_only.end || phys + HUGE_PAGE <= read_only.start {
            map(root, DIRECT_MAP + phys, phys, HUGE | NO_EXECUTE | WRITE);
            continue;
        }
        for phys in (phys..phys + HUGE_PAGE).step_by(PAGE as usize) {
            let write = if read_only.contains(&phys) { 0 } else { WRITE };
            map(root, DIRECT_MAP + phys, phys, NO_EXECUTE | write);
        }
    }

    // SAFETY: the code running, its stack and its data keep their addresses.
    // No entry is global, so this also forgets every translation of boot.s.
    unsafe { asm!("mov cr3, {}", in(reg) root, options(nostack, preserves_flags)) }
    DIRECT_MAP_SIZE.store(end, Ordering::Relaxed);
}

/// Calls `f(entry)` for every page mapped by the tables the CPU is using.
pub fn for_each_page(mut f: impl FnMut(u64)) {
    fn walk(phys: u64, level: u32, f: &mut dyn FnMut(u64)) {
        for i in 0..512 {
            // SAFETY: a table in use, and nobody is changing it.
            let entry = unsafe { (*table(phys))[i] };
            if entry & PRESENT == 0 {
                continue;
            }
            if level == 1 || entry & HUGE != 0 {
                f(entry);
            } else {
                walk(entry & ADDRESS, level - 1, f);
            }
        }
    }
    let root: u64;
    // SAFETY: only reads the register.
    unsafe { asm!("mov {}, cr3", out(reg) root, options(nomem, nostack, preserves_flags)) }
    walk(root & ADDRESS, 4, &mut f);
}
