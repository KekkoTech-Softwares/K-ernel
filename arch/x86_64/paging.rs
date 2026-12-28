// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// paging.rs — what the bits of a page table entry mean on x86-64.

use core::arch::asm;
use core::arch::x86_64::__cpuid;

use core::sync::atomic::{AtomicU64, Ordering};

use crate::mm::paging::{Access, Entry, phys_to_virt};

const PRESENT: u64 = 1 << 0;
const WRITE: u64 = 1 << 1;
const USER: u64 = 1 << 2;
const HUGE: u64 = 1 << 7; // in a page directory: 2 MiB, no table below
const NO_EXECUTE: u64 = 1 << 63;
const ADDRESS: u64 = 0x000F_FFFF_FFFF_F000;

/// First physical address the kernel will never use: past what the CPU can
/// address, or past the 64 TiB set aside for the direct map.
pub fn phys_limit() -> u64 {
    // Leaf 0x80000008 is there on every CPU with long mode.
    let bits = __cpuid(0x8000_0008).eax & 0xFF;
    1 << bits.clamp(32, 46)
}

/// Everything allowed: the last level is the one that decides. Except that programs
/// are kept out of the kernel's twice.
pub fn table(phys: u64, user: bool) -> u64 {
    phys | PRESENT | WRITE | if user { USER } else { 0 }
}

pub fn page(phys: u64, access: Access, huge: bool) -> u64 {
    let flags = match access {
        Access::Code => 0,
        Access::ReadOnly => NO_EXECUTE,
        // The firmware marks device ranges uncacheable in the MTRRs, and those
        // win over what is written here.
        Access::Data | Access::Device => NO_EXECUTE | WRITE,
        Access::UserCode => USER,
        Access::UserReadOnly => USER | NO_EXECUTE,
        Access::UserData => USER | NO_EXECUTE | WRITE,
    };
    phys | flags | PRESENT | if huge { HUGE } else { 0 }
}

/// `last`: the entry comes from the last level, where HUGE means something else.
pub fn decode(entry: u64, last: bool) -> Entry {
    if entry & PRESENT == 0 {
        Entry::Absent
    } else if last || entry & HUGE != 0 {
        Entry::Page {
            phys: entry & ADDRESS,
            write: entry & WRITE != 0,
            execute: entry & NO_EXECUTE == 0,
            user: entry & USER != 0,
        }
    } else {
        Entry::Table(entry & ADDRESS)
    }
}

/// After adding a page to tables in use. The CPU never remembers an absence.
pub fn publish() {}

/// Before running code that was just written: x86 notices by itself.
pub fn publish_code(_code: &[u8]) {}

/// The kernel's tables, without any program.
static KERNEL_ROOT: AtomicU64 = AtomicU64::new(0);

/// There is one tree for both halves: the upper one of every program is the
/// kernel's. No table can appear at the top level later: the last one is the one for
/// the stacks of the tasks, and task::init() makes it.
pub fn share_kernel(new: u64) {
    let table = |phys| phys_to_virt(phys, 4096).unwrap().cast::<[u64; 512]>();
    // SAFETY: `new` is a table nobody uses yet; the other one is only read.
    unsafe {
        let kernel = &*table(KERNEL_ROOT.load(Ordering::Relaxed));
        (&mut (*table(new)))[256..].copy_from_slice(&kernel[256..]);
    }
}

/// Moves to the memory of a program, or away from all of them.
///
/// # Safety
/// The program's tables stay alive for as long as they are in use.
pub unsafe fn enter(space: Option<u64>) {
    let wanted = space.unwrap_or(KERNEL_ROOT.load(Ordering::Relaxed));
    // Writing it forgets every translation: not when nothing changes.
    if wanted != root() {
        // SAFETY: both have the kernel in the upper half.
        unsafe { asm!("mov cr3, {}", in(reg) wanted, options(nostack, preserves_flags)) }
    }
}

/// # Safety
/// The tables at `root` map the code that is running, its stack and its data
/// where they are now.
pub unsafe fn activate(root: u64) {
    // No entry is global, so this also forgets every older translation.
    KERNEL_ROOT.store(root, Ordering::Relaxed);
    // SAFETY: per the caller.
    unsafe { asm!("mov cr3, {}", in(reg) root, options(nostack, preserves_flags)) }
}

pub fn root() -> u64 {
    let root: u64;
    // SAFETY: only reads the register.
    unsafe { asm!("mov {}, cr3", out(reg) root, options(nomem, nostack, preserves_flags)) }
    root & ADDRESS
}
