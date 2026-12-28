// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// pit.rs — the 8254 timer, channel 0: the heartbeat of the kernel.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::idt::irq_register;
use super::io::{inb, outb, outb_wait};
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
fn tick() {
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

/// Waits with the CPU busy, for when there are no interrupts yet. On channel 2, the
/// one of the speaker, which has a switch and can be read: channel 0 is not touched.
pub fn wait_ms(ms: u32) {
    const GATE: u16 = 0x61; // bit 0 starts the count, bit 1 is the speaker, bit 5 the end
    for _ in 0..ms.div_ceil(50) {
        let [low, high] = ((BASE_HZ / 20) as u16).to_le_bytes(); // 50 ms: 55 is the most
        // SAFETY: a count from there to zero, once, in silence. Bounded, should there
        // be no such chip: each read takes about a microsecond.
        unsafe {
            outb(GATE, inb(GATE) & !0b11);
            outb_wait(COMMAND, 0xB0); // channel 2, low byte then high byte, mode 0
            outb_wait(0x42, low);
            outb_wait(0x42, high);
            outb(GATE, inb(GATE) & !0b10 | 1);
            (0..1_000_000).find(|_| inb(GATE) & 1 << 5 != 0);
            outb(GATE, inb(GATE) & !0b11);
        }
    }
}

/// Ticks since init().
pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}
