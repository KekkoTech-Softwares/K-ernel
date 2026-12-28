// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// serial.rs — PL011 UART, where the device tree says it is. Polled on the way
// out, by interrupt on the way in.

use core::ptr::null_mut;
use core::sync::atomic::{AtomicPtr, Ordering};

use crate::input;

const DATA: usize = 0x00 / 4;
const FLAGS: usize = 0x18 / 4;
const LINE_CONTROL: usize = 0x2C / 4;
const CONTROL: usize = 0x30 / 4;
const INTERRUPT_MASK: usize = 0x38 / 4;
const INTERRUPT_CLEAR: usize = 0x44 / 4;
const RECEIVE_EMPTY: u32 = 1 << 4;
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
        base.add(INTERRUPT_MASK).write_volatile(0); // none, until listen()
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

/// From here on, what arrives is input.
pub fn listen() {
    let base = BASE.load(Ordering::Relaxed);
    assert!(!base.is_null(), "serial: listening before init()");
    // SAFETY: what init() was given. Two interrupts: the FIFO is filling up, or
    // there is something in it and the line has gone quiet.
    unsafe {
        // What came during the boot goes: a new byte raises the request only if it
        // finds the FIFO empty, so one left in there would silence the port for
        // good. Bounded, as below.
        for _ in 0..1024 {
            if base.add(FLAGS).read_volatile() & RECEIVE_EMPTY != 0 {
                break;
            }
            base.add(DATA).read_volatile();
        }
        base.add(INTERRUPT_CLEAR).write_volatile(0x7FF);
        base.add(INTERRUPT_MASK).write_volatile(1 << 4 | 1 << 6);
    }
}

pub fn on_interrupt() {
    let base = BASE.load(Ordering::Relaxed);
    // SAFETY: only listen() makes this interrupt possible, and it checked. Bounded
    // by the size of the FIFO: a line that never stops must not keep the machine in
    // here. Emptying the FIFO is what lowers the request.
    unsafe {
        for _ in 0..32 {
            if base.add(FLAGS).read_volatile() & RECEIVE_EMPTY != 0 {
                break;
            }
            input::push(base.add(DATA).read_volatile() as u8);
        }
    }
}
