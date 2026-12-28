// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// gic.rs — GICv3, the interrupt controller. One CPU, and the two lines we use.
//
// The distributor and the redistributor are memory; acknowledging and ending an
// interrupt go through system registers.

use core::arch::asm;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use super::{serial, timer};
use crate::task;

/// Interrupt ids from here to 1023 mean "nothing to serve".
const SPECIAL: u32 = 1020;

const GICD_CTLR: usize = 0x0000 / 4;
const GICD_TYPER: usize = 0x0004 / 4;
// Shared lines, 32 and up: a bit, a byte or a 64-bit word for each.
const GICD_IGROUPR: usize = 0x0080 / 4;
const GICD_ISENABLER: usize = 0x0100 / 4;
const GICD_ICENABLER: usize = 0x0180 / 4;
const GICD_IPRIORITYR: usize = 0x0400;
const GICD_ICFGR: usize = 0x0C00 / 4;
const GICD_IROUTER: usize = 0x6000;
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

static DISTRIBUTOR: AtomicU64 = AtomicU64::new(0);
static REDISTRIBUTOR: AtomicU64 = AtomicU64::new(0);
/// The shared line of the serial port, once it is open.
static SERIAL_LINE: AtomicU32 = AtomicU32::new(0);

/// Register `index` of this CPU's redistributor, for the self tests too.
pub fn redistributor(index: usize) -> *mut u32 {
    (REDISTRIBUTOR.load(Ordering::Relaxed) as *mut u32).wrapping_add(index)
}

/// # Safety
/// The two frames are mapped as device memory, for good.
pub unsafe fn init(distributor: *mut u32, redistributor_base: *mut u32) {
    DISTRIBUTOR.store(distributor as u64, Ordering::Relaxed);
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

        // Whatever the firmware had open is not for us.
        for i in 1..=(distributor.add(GICD_TYPER).read_volatile() & 0x1F) as usize {
            distributor.add(GICD_ICENABLER + i).write_volatile(u32::MAX);
        }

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

/// Opens the line of the serial port, one of those any CPU could serve.
/// False if there is no such line: the number comes from the device tree.
pub fn enable_shared(line: u32) -> bool {
    let distributor = DISTRIBUTOR.load(Ordering::Relaxed) as *mut u32;
    let (word, bit, line) = (line as usize / 32, 1 << (line % 32), line as usize);
    let mpidr: u64;
    // SAFETY: init() has run; every write concerns this line alone.
    unsafe {
        let lines = 32 * (1 + (distributor.add(GICD_TYPER).read_volatile() as usize & 0x1F));
        if !(32..lines.min(1020)).contains(&line) {
            return false;
        }
        SERIAL_LINE.store(line as u32, Ordering::Relaxed);
        asm!("mrs {}, mpidr_el1", out(reg) mpidr, options(nomem, nostack));
        let group = distributor.add(GICD_IGROUPR + word);
        group.write_volatile(group.read_volatile() | bit);
        distributor.cast::<u8>().add(GICD_IPRIORITYR + line).write_volatile(0xA0);
        // By level, two bits a line: what is left in the FIFO asks again.
        let config = distributor.add(GICD_ICFGR + line / 16);
        config.write_volatile(config.read_volatile() & !(0b11 << (line % 16 * 2)));
        let router = distributor.cast::<u8>().add(GICD_IROUTER + 8 * line).cast::<u64>();
        router.write_volatile(mpidr & 0xFF_00FF_FFFF); // to this CPU
        distributor.add(GICD_ISENABLER + word).write_volatile(bit);
    }
    true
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
        _ if id == SERIAL_LINE.load(Ordering::Relaxed) => serial::on_interrupt(),
        _ => panic!("gic: interrupt {id} was never enabled"),
    }
    // SAFETY: ICC_EOIR1_EL1, with the id just acknowledged.
    unsafe { asm!("msr S3_0_C12_C12_1, {}", "isb", in(reg) id as u64, options(nostack)) }
    if id == timer::LINE {
        task::tick(); // after the line above: it may come back much later
    }
}
