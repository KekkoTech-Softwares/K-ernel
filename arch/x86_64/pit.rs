// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// pit.rs — the 8254 timer, channel 0: the heartbeat of the kernel. The contract
// of the two arch_timer_* functions is in include/arch.h.

use core::ffi::c_void;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::idt::arch_irq_register;
use super::io::outb_wait;
use crate::kprint;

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
extern "C" fn tick(_ctx: *mut c_void) {
    TICKS.fetch_add(1, Ordering::Relaxed);
}

/// Clamped, not truncated: 1 Hz truncated to 16 bits would tick at 88 Hz, and a
/// divisor that came out 0 would be read by the chip as 65536.
pub fn divisor(hz: u32) -> u16 {
    (BASE_HZ / hz).min(0xFFFF) as u16
}

#[unsafe(no_mangle)]
extern "C" fn arch_timer_init(hz: u32) {
    static ARMED: AtomicBool = AtomicBool::new(false);
    assert!(
        !ARMED.swap(true, Ordering::Relaxed),
        "arch_timer_init: already running, {hz} Hz asked for a second time"
    );
    assert!(
        (MIN_HZ..=MAX_HZ).contains(&hz),
        "arch_timer_init: {hz} Hz is outside [{MIN_HZ}, {MAX_HZ}]"
    );
    let divisor = divisor(hz);
    if hz < HARDWARE_MIN_HZ {
        kprint!("pit: {hz} Hz is slower than the 8254 can tick, using divisor {divisor}\n");
    }

    let [low, high] = divisor.to_le_bytes();
    // SAFETY: control word, then the count in the order it announces.
    unsafe {
        outb_wait(COMMAND, CHANNEL_0_MODE_3);
        outb_wait(CHANNEL_0, low);
        outb_wait(CHANNEL_0, high);
    }
    arch_irq_register(IRQ as u32, Some(tick), null_mut()); // opens the line too
}

#[unsafe(no_mangle)]
pub extern "C" fn arch_timer_ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}
