// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// pit.rs — time: the heartbeat of the kernel, and waiting without one.
//
// The ticks come from the timer inside the CPU (apic.rs), or from the 8254, channel 0,
// where there is none.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use core::arch::x86_64::{__cpuid, _rdtsc};

use super::idt::irq_register;
use super::io::{inb, outb, outb_wait};
use super::{apic, pic};
use crate::console::kerr;

pub const IRQ: usize = 0;
/// 14.31818 MHz, the NTSC crystal of the first IBM PC, divided by 12.
pub const BASE_HZ: u32 = 1_193_182;
pub const MIN_HZ: u32 = 1;
pub const MAX_HZ: u32 = 1000;
/// Slowest rate a 16-bit divisor can give: 1193182 / 65535 = 18.2.
pub const HARDWARE_MIN_HZ: u32 = 19;

const CHANNEL_0: u16 = 0x40;
const COMMAND: u16 = 0x43;
/// Channel 0, low byte then high byte, mode 3 (square wave), binary.
const CHANNEL_0_MODE_3: u8 = 0x36;

/// Written by tick() only, read by anyone.
static TICKS: AtomicU64 = AtomicU64::new(0);

/// Runs with interrupts off: short, and it never prints.
pub fn tick() {
    TICKS.fetch_add(1, Ordering::Relaxed);
}

/// Clamped, not truncated: 1 Hz truncated to 16 bits would tick at 88 Hz, and a
/// divisor that came out 0 would be read by the chip as 65536.
pub fn divisor(hz: u32) -> u16 {
    (BASE_HZ / hz).min(0xFFFF) as u16
}

/// Starts ticking, once, at boot. Any rate in [MIN_HZ, MAX_HZ] can be asked for;
/// what comes is the closest one that is **not slower**, so a timeout can expire
/// a little early but never late.
pub fn init(hz: u32) {
    static ARMED: AtomicBool = AtomicBool::new(false);
    assert!(
        !ARMED.swap(true, Ordering::Relaxed),
        "timer: already running, {hz} Hz asked for a second time"
    );
    assert!(
        (MIN_HZ..=MAX_HZ).contains(&hz),
        "timer: {hz} Hz is outside [{MIN_HZ}, {MAX_HZ}]"
    );
    if apic::start(hz) {
        return;
    }
    let divisor = divisor(hz);
    if hz < HARDWARE_MIN_HZ {
        kerr!("pit: {hz} Hz is slower than the 8254 can tick, using divisor {divisor}\n");
    }

    let [low, high] = divisor.to_le_bytes();
    // SAFETY: control word, then the count in the order it announces.
    unsafe {
        outb_wait(COMMAND, CHANNEL_0_MODE_3);
        outb_wait(CHANNEL_0, low);
        outb_wait(CHANNEL_0, high);
    }
    irq_register(IRQ, tick); // opens the line too
}

const GATE: u16 = 0x61; // bit 0 starts channel 2, bit 1 is the speaker, bit 5 the end

/// Counts down from there to zero, once, in silence. On channel 2, the one of the
/// speaker, which has a switch and can be read: channel 0 is not touched.
fn count_down(from: u16) {
    let [low, high] = from.to_le_bytes();
    // SAFETY: the sequence of the datasheet, on a channel nobody uses.
    unsafe {
        outb(GATE, inb(GATE) & !0b11);
        outb_wait(COMMAND, 0xB0); // channel 2, low byte then high byte, mode 0
        outb_wait(0x42, low);
        outb_wait(0x42, high);
        outb(GATE, inb(GATE) & !0b10 | 1);
    }
}

/// Recent PCs have an 8254 that answers and does not count.
fn is_counting() -> bool {
    // SAFETY: the count as it is now, held while its two bytes are read.
    let count = || unsafe {
        outb(COMMAND, 0x80);
        [inb(0x42), inb(0x42)]
    };
    count_down(u16::MAX);
    let start = count();
    // SAFETY: only takes time, about a microsecond each.
    (0..200).any(|_| {
        unsafe { inb(0x80) };
        count() != start
    })
}

/// How fast the CPU's own counter runs, as the CPU says.
// ponytail: a guess where it does not say. It takes a PC without a working 8254 and
// with a CPU older than those: the clock of ACPI would do, if one turns up.
fn counter_hz() -> u64 {
    let last = __cpuid(0).eax;
    let crystal = if last >= 0x15 { Some(__cpuid(0x15)) } else { None };
    if let Some(c) = crystal.filter(|c| c.eax != 0 && c.ebx != 0 && c.ecx != 0) {
        return c.ecx as u64 * c.ebx as u64 / c.eax as u64;
    }
    let mhz = if last >= 0x16 { __cpuid(0x16).eax & 0xFFFF } else { 0 };
    if mhz != 0 { mhz as u64 * 1_000_000 } else { 3_000_000_000 }
}

/// Waits with the CPU busy, for when there are no interrupts yet.
pub fn wait_ms(ms: u32) {
    if !is_counting() {
        let cycles = counter_hz() / 1000 * ms as u64;
        // SAFETY: only reads the counter.
        let now = || unsafe { _rdtsc() };
        let start = now();
        while now().wrapping_sub(start) < cycles {}
        return;
    }
    for _ in 0..ms.div_ceil(50) {
        count_down((BASE_HZ / 20) as u16); // 50 ms: 55 is the most
        // SAFETY: reading changes nothing. Bounded all the same.
        (0..1_000_000).find(|_| unsafe { inb(GATE) } & 1 << 5 != 0);
    }
    // SAFETY: stops it.
    unsafe { outb(GATE, inb(GATE) & !0b11) };
}

/// Holds the ticks back, or lets them come.
pub fn hold(held: bool) {
    match (apic::is_active(), held) {
        (true, _) => apic::mask(held),
        (_, true) => pic::mask(IRQ),
        (_, false) => pic::unmask(IRQ),
    }
}

/// Ticks since init().
pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}
