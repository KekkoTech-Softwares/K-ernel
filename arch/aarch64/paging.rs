// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// paging.rs — what the bits of a page table entry mean on ARMv8-A, stage 1.

use core::arch::asm;

use crate::mm::paging::{Access, Entry};

const VALID: u64 = 1 << 0;
/// Set in tables, and in pages of the last level. Clear in a 2 MiB block.
const NOT_BLOCK: u64 = 1 << 1;
/// Index into MAIR_EL1, which boot.s wrote: 0 is normal memory, 1 device.
const DEVICE: u64 = 1 << 2;
const USER: u64 = 1 << 6;
const READ_ONLY: u64 = 1 << 7;
const INNER_SHAREABLE: u64 = 3 << 8;
/// Without it the first access faults.
const ACCESSED: u64 = 1 << 10;
const NO_EXECUTE: u64 = 1 << 53;
/// Not from ring 3 either, whatever the page is.
const NO_EXECUTE_USER: u64 = 1 << 54;
const ADDRESS: u64 = 0x0000_FFFF_FFFF_F000;

/// First physical address the kernel will never use: past what the CPU can
/// address, or past the 64 TiB set aside for the direct map.
pub fn phys_limit() -> u64 {
    let features: u64;
    // SAFETY: only reads the register.
    unsafe { asm!("mrs {}, id_aa64mmfr0_el1", out(reg) features, options(nomem, nostack)) }
    let bits = [32, 36, 40, 42, 44].get(features as usize & 0xF).copied().unwrap_or(46);
    1 << bits
}

pub fn table(phys: u64) -> u64 {
    phys | VALID | NOT_BLOCK
}

pub fn page(phys: u64, access: Access, huge: bool) -> u64 {
    let flags = match access {
        Access::Code => READ_ONLY | INNER_SHAREABLE,
        Access::ReadOnly => READ_ONLY | NO_EXECUTE | INNER_SHAREABLE,
        Access::Data => NO_EXECUTE | INNER_SHAREABLE,
        Access::Device => NO_EXECUTE | DEVICE,
    };
    phys | flags | NO_EXECUTE_USER | ACCESSED | VALID | if huge { 0 } else { NOT_BLOCK }
}

/// `last`: the entry comes from the last level, where NOT_BLOCK means nothing.
pub fn decode(entry: u64, last: bool) -> Entry {
    if entry & VALID == 0 {
        Entry::Absent
    } else if last || entry & NOT_BLOCK == 0 {
        Entry::Page {
            write: entry & READ_ONLY == 0,
            execute: entry & (NO_EXECUTE | NO_EXECUTE_USER) != NO_EXECUTE | NO_EXECUTE_USER,
            user: entry & USER != 0,
        }
    } else {
        Entry::Table(entry & ADDRESS)
    }
}

/// After adding a page to tables in use. The CPU never remembers an absence, but it
/// may be slow to notice that there is something now.
pub fn publish() {
    // SAFETY: two barriers.
    unsafe { asm!("dsb ishst", "isb", options(nostack, preserves_flags)) }
}

/// # Safety
/// The tables at `root` map the code that is running, its stack and its data
/// where they are now.
pub unsafe fn activate(root: u64) {
    // Two translations of different sizes for one address must never meet in the
    // TLB. The ones of boot.s belong to ASID 0 only, so moving to ASID 1 in the
    // same write hides them all, and then they can be thrown away.
    // WXN last: from there on the CPU itself refuses to execute what is
    // writable, whatever the tables say.
    // SAFETY: per the caller.
    unsafe {
        asm!(
            "dsb ish",
            "msr ttbr1_el1, {root}",
            "isb",
            "tlbi vmalle1",
            "dsb nsh",
            "isb",
            "mrs {t}, sctlr_el1",
            "orr {t}, {t}, #(1 << 19)",
            "msr sctlr_el1, {t}",
            "isb",
            "tlbi vmalle1",
            "dsb nsh",
            "isb",
            root = in(reg) root | 1 << 48,
            t = out(reg) _,
            options(nostack, preserves_flags),
        );
    }
}

pub fn root() -> u64 {
    let root: u64;
    // SAFETY: only reads the register.
    unsafe { asm!("mrs {}, ttbr1_el1", out(reg) root, options(nomem, nostack)) }
    root & ADDRESS
}
