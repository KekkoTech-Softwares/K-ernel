// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// serial.rs — COM1: the kernel log. Unlike the screen it has a history, and QEMU
// can send it to the host terminal. Polled on the way out, by interrupt on the way
// in.

use core::sync::atomic::{AtomicBool, Ordering};

use super::idt::irq_register;
use super::io::{inb, outb};
use crate::input;

const IRQ: usize = 4;
const COM1: u16 = 0x3F8;
const DATA: u16 = COM1; // divisor low byte while DLAB = 1
const INT_ENABLE: u16 = COM1 + 1; // divisor high byte while DLAB = 1
const FIFO_CTRL: u16 = COM1 + 2;
const LINE_CTRL: u16 = COM1 + 3;
const MODEM_CTRL: u16 = COM1 + 4;
const LINE_STATUS: u16 = COM1 + 5;
const SCRATCH: u16 = COM1 + 7; // does nothing, and remembers

/// Few PCs still have one, and waiting for it to be ready would be for ever.
static PRESENT: AtomicBool = AtomicBool::new(false);

pub fn is_present() -> bool {
    PRESENT.load(Ordering::Relaxed)
}

pub fn init() {
    // SAFETY: nothing depends on that register.
    let present = [0x5A, 0xA5].iter().all(|&byte| unsafe {
        outb(SCRATCH, byte);
        inb(SCRATCH) == byte
    });
    PRESENT.store(present, Ordering::Relaxed);
    if !present {
        return;
    }
    // SAFETY: the documented 16550 setup sequence, on its own ports.
    unsafe {
        outb(INT_ENABLE, 0x00); // no interrupts, until listen()
        outb(LINE_CTRL, 0x80); // DLAB = 1: the first two registers are the divisor
        outb(DATA, 0x03); // 115200 / 3 = 38400 baud
        outb(INT_ENABLE, 0x00);
        outb(LINE_CTRL, 0x03); // DLAB = 0, 8 bits, no parity, 1 stop
        outb(FIFO_CTRL, 0xC7); // enable and clear the FIFO
        outb(MODEM_CTRL, 0x0B); // DTR, RTS, OUT2
    }
}

pub fn put(c: u8) {
    if !is_present() {
        return;
    }
    if c == b'\n' {
        put(b'\r'); // terminals expect CRLF
    }
    // SAFETY: bit 5 of the line status says the chip can take another byte.
    unsafe {
        while inb(LINE_STATUS) & 0x20 == 0 {}
        outb(DATA, c);
    }
}

fn on_interrupt() {
    // Bounded by the size of the FIFO: a line that never stops must not keep the
    // machine in here.
    for _ in 0..16 {
        // SAFETY: bit 0 of the status says there is a byte to take.
        unsafe {
            if inb(LINE_STATUS) & 1 == 0 {
                break;
            }
            input::push(inb(DATA));
        }
    }
    // The PIC notices a request only when it rises. Were there bytes left, this one
    // would stay up and never rise again: down and up by hand.
    // SAFETY: the same value listen() wrote.
    unsafe {
        outb(INT_ENABLE, 0x00);
        outb(INT_ENABLE, 0x01);
    }
}

/// From here on, what arrives is input.
pub fn listen() {
    if !is_present() {
        return;
    }
    irq_register(IRQ, on_interrupt);
    // SAFETY: an interrupt for each byte received, and for nothing else.
    unsafe { outb(INT_ENABLE, 0x01) }
}
