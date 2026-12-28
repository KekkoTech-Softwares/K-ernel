// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// serial.rs — PL011 UART, polled, output only. Where it is, the device tree says.

use core::ptr::null_mut;
use core::sync::atomic::{AtomicPtr, Ordering};

const DATA: usize = 0x00 / 4;
const FLAGS: usize = 0x18 / 4;
const LINE_CONTROL: usize = 0x2C / 4;
const CONTROL: usize = 0x30 / 4;
const TRANSMIT_FULL: u32 = 1 << 5;

/// Null until init(): what is printed before goes nowhere.
static BASE: AtomicPtr<u32> = AtomicPtr::new(null_mut());

/// The baud rate stays the one the firmware chose: it depends on a clock whose
/// speed we do not know.
///
/// # Safety
/// `base` is where a PL011 is mapped, as device memory, for good.
pub unsafe fn init(base: *mut u32) {
    // SAFETY: registers of the device, per the caller.
    unsafe {
        base.add(LINE_CONTROL).write_volatile(0x70); // 8 bits, FIFO on
        base.add(CONTROL).write_volatile(0x301); // on, both directions
    }
    BASE.store(base, Ordering::Relaxed);
}

pub fn put(c: u8) {
    let base = BASE.load(Ordering::Relaxed);
    if base.is_null() {
        return;
    }
    if c == b'\n' {
        put(b'\r'); // terminals expect CRLF
    }
    // SAFETY: not null, so it is what init() was given.
    unsafe {
        while base.add(FLAGS).read_volatile() & TRANSMIT_FULL != 0 {
            core::hint::spin_loop();
        }
        base.add(DATA).write_volatile(c as u32);
    }
}
