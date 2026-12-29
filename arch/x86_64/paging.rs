// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// paging.rs — what the bits of a page table entry mean on x86-64.

use core::arch::asm;
use core::arch::x86_64::__cpuid;
use core::ops::Range;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::RacyCell;
use crate::mm::paging::{Access, DIRECT_MAP, Entry, image_phys, phys_to_virt};

const PRESENT: u64 = 1 << 0;
const WRITE: u64 = 1 << 1;
const USER: u64 = 1 << 2;
/// Entry 1 of the table of memory types, see activate().
const WRITE_THROUGH: u64 = 1 << 3;
const NO_CACHE: u64 = 1 << 4;
const HUGE: u64 = 1 << 7; // in a page directory: 2 MiB, no table below
const NO_EXECUTE: u64 = 1 << 63;
const ADDRESS: u64 = 0x000F_FFFF_FFFF_F000;

/// Maps the screen in the tables of boot.s, that stop at 4 GiB: some are further up.
/// False: it cannot be reached.
pub fn early_map(range: &Range<u64>) -> bool {
    #[repr(C, align(4096))]
    struct Table([u64; 512]);
    static TABLES: RacyCell<[Table; 2]> = RacyCell::new([const { Table([0; 512]) }; 2]);
    const GIB: u64 = 1 << 30;
    if range.end <= super::BOOT_MAPPED {
        return true;
    }
    if range.end > phys_limit() || range.start / GIB != (range.end - 1) / GIB {
        return false;
    }
    let live = |phys| (DIRECT_MAP + phys) as *mut [u64; 512];
    // SAFETY: at boot, once, with nothing else changing the tables; the two added are
    // part of the image, and empty places are all that is filled.
    unsafe {
        let [upper, lower] = &mut *TABLES.get();
        for (i, entry) in lower.0.iter_mut().enumerate() {
            let phys = range.start / GIB * GIB + i as u64 * (2 << 20);
            *entry = page(phys, Access::Data, true);
        }
        let lower = table(image_phys(&raw const *lower as u64), false);
        let slot = &mut (*live(root()))[256 + (range.start >> 39) as usize];
        if *slot & PRESENT == 0 {
            *slot = table(image_phys(&raw const *upper as u64), false);
        }
        (*live(*slot & ADDRESS))[(range.start / GIB % 512) as usize] = lower;
    }
    true
}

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
        // The firmware marks the registers of devices uncacheable in the MTRRs, and
        // those win over what is written here.
        Access::Data => NO_EXECUTE | WRITE,
        // The only one here is the screen: writes can be gathered, and it is many
        // times faster.
        Access::Device => NO_EXECUTE | WRITE | WRITE_THROUGH,
        Access::Registers => NO_EXECUTE | WRITE | WRITE_THROUGH | NO_CACHE, // entry 3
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

/// The kernel's tables, without any program. A pair, as for programs: the second is
/// what share_kernel() gives them of the kernel.
static KERNEL_ROOT: AtomicU64 = AtomicU64::new(0);

/// The root of a program is two tables, one after the other. The second is in use while
/// the program runs, on the CPUs where it cannot be the first: see speculation.rs.
pub const ROOTS: usize = 2;
pub const FOR_PROGRAM: u64 = 0x1000;

/// There is one tree for both halves: the upper one of every program is the
/// kernel's. No table can appear at the top level later: the last one is the one for
/// the stacks of the tasks, and task::init() makes it.
pub fn share_kernel(new: u64) {
    let table = |phys| phys_to_virt(phys, 4096).unwrap().cast::<[u64; 512]>();
    for which in [0, FOR_PROGRAM] {
        // SAFETY: `new` is a table nobody uses yet; the other one is only read.
        unsafe {
            let kernel = &*table(KERNEL_ROOT.load(Ordering::Relaxed) + which);
            (&mut (*table(new + which)))[256..].copy_from_slice(&kernel[256..]);
        }
    }
}

/// The memory of a program is all there, and will not grow.
pub fn seal(root: u64) {
    let table = |phys| phys_to_virt(phys, 4096).unwrap().cast::<[u64; 512]>();
    // SAFETY: two tables of the same program, that has not started yet.
    unsafe { (&mut (*table(root + FOR_PROGRAM)))[..256].copy_from_slice(&(&(*table(root)))[..256]) }
}

/// Moves to the memory of a program, or away from all of them.
///
/// # Safety
/// The program's tables stay alive for as long as they are in use.
pub unsafe fn enter(space: Option<u64>) {
    let wanted = space.unwrap_or(KERNEL_ROOT.load(Ordering::Relaxed));
    // Writing it forgets every translation: not when nothing changes.
    if wanted != root() {
        if space.is_some() {
            super::speculation::change_program();
        }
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
    // SAFETY: per the caller. The memory types are the ones of a CPU out of reset, but
    // for number 1, write-through, that becomes write-combining: no page in use has it.
    // What the caches hold of the screen goes out first, or it could come out later,
    // over newer pixels.
    unsafe {
        asm!("wrmsr", in("ecx") 0x277, in("eax") 0x0007_0106, in("edx") 0x0007_0406, options(nostack));
        asm!("wbinvd", options(nostack, preserves_flags));
        asm!("mov cr3, {}", in(reg) root, options(nostack, preserves_flags));
    }
}

pub fn root() -> u64 {
    let root: u64;
    // SAFETY: only reads the register.
    unsafe { asm!("mov {}, cr3", out(reg) root, options(nomem, nostack, preserves_flags)) }
    root & ADDRESS
}
