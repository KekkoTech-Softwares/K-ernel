// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// paging.rs — what the bits of a page table entry mean on ARMv8-A, stage 1.

use core::arch::asm;

use crate::mm::paging::{Access, Entry, image_phys};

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
/// Belongs to one address space: enter() makes the CPU forget these.
const NOT_GLOBAL: u64 = 1 << 11;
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

pub fn table(phys: u64, _user: bool) -> u64 {
    phys | VALID | NOT_BLOCK
}

pub fn page(phys: u64, access: Access, huge: bool) -> u64 {
    let flags = match access {
        Access::Code => READ_ONLY | INNER_SHAREABLE,
        Access::ReadOnly => READ_ONLY | NO_EXECUTE | INNER_SHAREABLE,
        Access::Data => NO_EXECUTE | INNER_SHAREABLE,
        Access::Device | Access::Registers => NO_EXECUTE | DEVICE,
        Access::UserCode => USER | READ_ONLY | NO_EXECUTE | INNER_SHAREABLE,
        Access::UserReadOnly => USER | READ_ONLY | NO_EXECUTE | INNER_SHAREABLE,
        Access::UserData => USER | NO_EXECUTE | INNER_SHAREABLE,
    };
    let flags = flags
        | if access == Access::UserCode { 0 } else { NO_EXECUTE_USER }
        | if flags & USER != 0 { NOT_GLOBAL } else { 0 };
    phys | flags | ACCESSED | VALID | if huge { 0 } else { NOT_BLOCK }
}

/// `last`: the entry comes from the last level, where NOT_BLOCK means nothing.
pub fn decode(entry: u64, last: bool) -> Entry {
    if entry & VALID == 0 {
        Entry::Absent
    } else if last || entry & NOT_BLOCK == 0 {
        Entry::Page {
            phys: entry & ADDRESS,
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

/// Before running code that was just written: the CPU reads it through another cache.
pub fn publish_code(code: &[u8]) {
    super::flush_cache(code.as_ptr(), code.len() as u64);
    // SAFETY: only forgets instructions already read.
    unsafe { asm!("ic iallu", "dsb nsh", "isb", options(nostack, preserves_flags)) }
}

#[repr(C, align(4096))]
struct Empty([u64; 512]);
/// The lower half when no program is running.
static EMPTY: Empty = Empty([0; 512]);

/// The kernel's half has tables of its own.
pub fn share_kernel(_new: u64) {}

/// How many tables the root of a program is.
pub const ROOTS: usize = 1;

/// The memory of a program is all there, and will not grow.
pub fn seal(_root: u64) {
    publish();
}

/// Moves to the memory of a program, or away from all of them.
///
/// # Safety
/// The program's tables stay alive for as long as they are in use.
pub unsafe fn enter(space: Option<u64>) {
    let wanted = space.unwrap_or(image_phys(&raw const EMPTY as u64));
    let current: u64;
    // ponytail: every program is ASID 1, so moving forgets the last one's pages. One
    // number each, when there are enough programs for it to show.
    // SAFETY: nothing of the kernel's is in the lower half.
    unsafe {
        asm!("mrs {}, ttbr0_el1", out(reg) current, options(nomem, nostack));
        if current != wanted {
            asm!(
                "dsb ishst",
                "msr ttbr0_el1, {}",
                "isb",
                "tlbi aside1, {}",
                "dsb nsh",
                "isb",
                in(reg) wanted,
                in(reg) 1u64 << 48,
                options(nostack, preserves_flags),
            );
        }
    }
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
