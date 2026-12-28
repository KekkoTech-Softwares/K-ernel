// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// gic.rs — GICv3, the interrupt controller. One CPU, and the one line we use.
//
// The distributor and the redistributor are memory; acknowledging and ending an
// interrupt go through system registers.

use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};

use super::timer;

/// Interrupt ids from here to 1023 mean "nothing to serve".
const SPECIAL: u32 = 1020;

const GICD_CTLR: usize = 0x0000 / 4;
const GICR_TYPER_HIGH: usize = 0x000C / 4;
const GICR_WAKER: usize = 0x0014 / 4;
/// The second 64 KiB of a redistributor: the private lines of its CPU.
const PRIVATE: usize = 0x1_0000 / 4;
pub const GICR_IGROUPR0: usize = PRIVATE + 0x0080 / 4;
pub const GICR_ISENABLER0: usize = PRIVATE + 0x0100 / 4;
const GICR_ICENABLER0: usize = PRIVATE + 0x0180 / 4;
const GICR_IPRIORITYR: usize = PRIVATE + 0x0400 / 4;
/// How much of a redistributor belongs to one CPU.
pub const REDISTRIBUTOR_SIZE: u64 = 0x2_0000;

static REDISTRIBUTOR: AtomicU64 = AtomicU64::new(0);

/// Register `index` of this CPU's redistributor, for the self tests too.
pub fn redistributor(index: usize) -> *mut u32 {
    (REDISTRIBUTOR.load(Ordering::Relaxed) as *mut u32).wrapping_add(index)
}

/// # Safety
/// The two frames are mapped as device memory, for good.
pub unsafe fn init(distributor: *mut u32, redistributor_base: *mut u32) {
    REDISTRIBUTOR.store(redistributor_base as u64, Ordering::Relaxed);
    let mpidr: u64;
    // SAFETY: the registers of a GICv3, in the order its manual asks for. The
    // waits end: they are for the hardware to catch up with one write.
    unsafe {
        asm!("mrs {}, mpidr_el1", out(reg) mpidr, options(nomem, nostack));
        // ponytail: the first redistributor must be ours. Search them all when
        // the other CPUs start.
        let affinity = (mpidr >> 32 & 0xFF) << 24 | mpidr & 0xFF_FFFF;
        let owner = redistributor(GICR_TYPER_HIGH).read_volatile() as u64;
        assert!(owner == affinity, "gic: first redistributor is for CPU {owner:#x}");

        // Affinity routing first and alone, then the group.
        distributor.add(GICD_CTLR).write_volatile(1 << 4);
        while distributor.add(GICD_CTLR).read_volatile() & 1 << 31 != 0 {}
        distributor.add(GICD_CTLR).write_volatile(1 << 4 | 1 << 1);
        while distributor.add(GICD_CTLR).read_volatile() & 1 << 31 != 0 {}

        let waker = redistributor(GICR_WAKER);
        waker.write_volatile(waker.read_volatile() & !(1 << 1));
        while waker.read_volatile() & 1 << 2 != 0 {}

        redistributor(GICR_ICENABLER0).write_volatile(u32::MAX);
        redistributor(GICR_IGROUPR0).write_volatile(u32::MAX); // all of them IRQ, not FIQ
        for i in 0..8 {
            redistributor(GICR_IPRIORITYR + i).write_volatile(0xA0A0_A0A0);
        }

        asm!(
            "msr S3_0_C12_C12_5, {sre}", // ICC_SRE_EL1: system registers on
            "isb",
            "msr S3_0_C4_C6_0, {mask}", // ICC_PMR_EL1: let every priority through
            "msr S3_0_C12_C12_4, xzr", // ICC_CTLR_EL1: ending an interrupt also closes it
            "msr S3_0_C12_C12_7, {one}", // ICC_IGRPEN1_EL1
            "isb",
            sre = in(reg) 7u64,
            mask = in(reg) 0xF0u64,
            one = in(reg) 1u64,
            options(nostack),
        );
    }
}

/// Opens one of the 32 private lines.
pub fn enable(line: u32) {
    assert!(line < 32);
    // SAFETY: init() has run; writing a 1 opens that line and no other.
    unsafe { redistributor(GICR_ISENABLER0).write_volatile(1 << line) }
}

/// The IRQ vector ends up here, with interrupts off.
pub fn dispatch() {
    let id: u64;
    // SAFETY: ICC_IAR1_EL1. Reading it acknowledges the interrupt.
    unsafe { asm!("mrs {}, S3_0_C12_C12_0", "dsb sy", out(reg) id, options(nostack)) }
    let id = id as u32 & 0xFF_FFFF;
    match id {
        SPECIAL..1024 => return, // it went away: nothing to end either
        timer::LINE => timer::tick(),
        _ => panic!("gic: interrupt {id} was never enabled"),
    }
    // SAFETY: ICC_EOIR1_EL1, with the id just acknowledged.
    unsafe { asm!("msr S3_0_C12_C12_1, {}", "isb", in(reg) id as u64, options(nostack)) }
}
