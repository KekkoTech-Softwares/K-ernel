// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// apic.rs — the interrupt controller inside the CPU, used for its timer.
//
// Recent PCs keep the 8254 without a clock to save power, and nobody would ever tick.
// The other devices still come through the pair of 8259: this one lets them pass.

use core::arch::asm;
use core::arch::x86_64::__cpuid;
use core::sync::atomic::{AtomicU64, Ordering};

use super::idt;
use super::pit::wait_ms;
use crate::mm::paging::DIRECT_MAP;

const BASE_MSR: u32 = 0x1B;
/// The registers are MSRs in x2APIC mode, that some firmwares turn on.
const X2APIC: u64 = 1;

const TASK_PRIORITY: u32 = 0x80;
const EOI: u32 = 0xB0;
const SPURIOUS: u32 = 0xF0;
const IN_SERVICE: u32 = 0x100; // eight of them, 16 bytes apart
pub const TIMER: u32 = 0x320;
const LINT0: u32 = 0x350;
const LINT1: u32 = 0x360;
const ERROR: u32 = 0x370;
const VERSION: u32 = 0x30;
/// Performance counters, temperature, corrected errors: which CPUs have them is in
/// VERSION, as the number of the last one there is.
const OTHERS: [(u32, u32); 3] = [(4, 0x340), (5, 0x330), (6, 0x2F0)];
const INITIAL: u32 = 0x380;
const CURRENT: u32 = 0x390;
const DIVIDE: u32 = 0x3E0;

pub const MASKED: u32 = 1 << 16;
const PERIODIC: u32 = 1 << 17;

/// Where the registers are: physical address, X2APIC, or 0 if it is not in use.
static AT: AtomicU64 = AtomicU64::new(0);

pub fn read_msr(msr: u32) -> u64 {
    let (low, high): (u32, u32);
    // SAFETY: only reads; callers check that the CPU has it.
    unsafe { asm!("rdmsr", in("ecx") msr, out("eax") low, out("edx") high, options(nostack)) }
    (high as u64) << 32 | low as u64
}

pub fn read(register: u32) -> u32 {
    match AT.load(Ordering::Relaxed) {
        X2APIC => read_msr(0x800 + (register >> 4)) as u32,
        // SAFETY: mapped, as everything below 4 GiB.
        at => unsafe { ((DIRECT_MAP + at + register as u64) as *const u32).read_volatile() },
    }
}

fn write(register: u32, value: u32) {
    match AT.load(Ordering::Relaxed) {
        // SAFETY: a register that exists; its effect is what the caller is after.
        X2APIC => unsafe {
            asm!("wrmsr", in("ecx") 0x800 + (register >> 4), in("eax") value, in("edx") 0,
                options(nostack));
        },
        // SAFETY: as above, and mapped.
        at => unsafe {
            ((DIRECT_MAP + at + register as u64) as *mut u32).write_volatile(value);
        },
    }
}

pub fn is_active() -> bool {
    AT.load(Ordering::Relaxed) != 0
}

pub fn eoi() {
    write(EOI, 0);
}

/// Holds the ticks back, or lets them come.
pub fn mask(masked: bool) {
    let timer = read(TIMER) & !MASKED;
    write(TIMER, timer | if masked { MASKED } else { 0 });
}

/// The other controller, the one that hands out interrupts to several CPUs: whatever
/// the firmware had it send would arrive on vectors that mean something else here.
fn silence_io_apic() {
    let at = (DIRECT_MAP + 0xFEC0_0000) as *mut u32; // the first is here on every PC
    // SAFETY: a register to choose, and one to read or write what was chosen. Mapped;
    // where there is nothing, all bits read as one.
    unsafe {
        at.write_volatile(1);
        let version = at.add(4).read_volatile();
        if version == u32::MAX || version == 0 {
            return;
        }
        for line in 0..=(version >> 16 & 0xFF).min(239) {
            at.write_volatile(0x10 + 2 * line);
            at.add(4).write_volatile(MASKED);
        }
    }
}

/// Starts ticking. False: there is no such timer, and nothing has changed.
pub fn start(hz: u32) -> bool {
    if __cpuid(1).edx & 1 << 9 == 0 {
        return false;
    }
    let base = read_msr(BASE_MSR);
    let at = if base & 1 << 10 != 0 { X2APIC } else { base & 0x000F_FFFF_FFFF_F000 };
    if base & 1 << 11 == 0 || at == 0 || at >= super::ALWAYS_MAPPED {
        return false;
    }
    AT.store(at, Ordering::Relaxed);

    silence_io_apic();
    write(TIMER, MASKED | idt::TIMER as u32);
    write(ERROR, MASKED);
    let last = read(VERSION) >> 16 & 0xFF;
    for (_, register) in OTHERS.into_iter().filter(|o| o.0 <= last) {
        // Only the ones that would come here as an ordinary interrupt: the others are
        // for the firmware, that needs them.
        let value = read(register);
        if value & 0x700 == 0 {
            write(register, value | MASKED);
        }
    }
    write(LINT0, 0x700); // the pair of 8259, that give the vector themselves
    write(LINT1, 0x400); // non-maskable
    write(TASK_PRIORITY, 0);
    write(SPURIOUS, 1 << 8 | idt::SPURIOUS as u32); // bit 8: on
    // Something the firmware was serving, and never finished, would block all the
    // lines below it.
    for _ in 0..256 {
        if (0..8).all(|i| read(IN_SERVICE + 0x10 * i) == 0) {
            break;
        }
        eoi();
    }

    // Nobody says how fast it counts, so it is measured. The shortest of three: being
    // held up can only make one longer.
    write(DIVIDE, 0b0011); // by 16
    let counted = (0..3).map(|_| {
        write(INITIAL, u32::MAX);
        wait_ms(50);
        u32::MAX - read(CURRENT)
    });
    let period = counted.min().unwrap_or(0) as u64 * 20 / hz as u64;
    write(INITIAL, 0);
    if !(1..=u32::MAX as u64).contains(&period) {
        AT.store(0, Ordering::Relaxed);
        return false;
    }
    write(TIMER, PERIODIC | idt::TIMER as u32);
    write(INITIAL, period as u32);
    true
}
