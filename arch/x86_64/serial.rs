// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// serial.rs — COM1, polled: the kernel log. Unlike the screen it has a history,
// and QEMU can send it to the host terminal.
//
// Called from kernel/kprintf.c; the declarations are in include/serial.h.

use core::ffi::c_char;

use super::io::{inb, outb};

const COM1: u16 = 0x3F8;
const DATA: u16 = COM1; // divisor low byte while DLAB = 1
const INT_ENABLE: u16 = COM1 + 1; // divisor high byte while DLAB = 1
const FIFO_CTRL: u16 = COM1 + 2;
const LINE_CTRL: u16 = COM1 + 3;
const MODEM_CTRL: u16 = COM1 + 4;
const LINE_STATUS: u16 = COM1 + 5;

#[unsafe(no_mangle)]
extern "C" fn serial_init() {
    // SAFETY: the documented 16550 setup sequence, on its own ports.
    unsafe {
        outb(INT_ENABLE, 0x00); // polling, no interrupts
        outb(LINE_CTRL, 0x80); // DLAB = 1: the first two registers are the divisor
        outb(DATA, 0x03); // 115200 / 3 = 38400 baud
        outb(INT_ENABLE, 0x00);
        outb(LINE_CTRL, 0x03); // DLAB = 0, 8 bits, no parity, 1 stop
        outb(FIFO_CTRL, 0xC7); // enable and clear the FIFO
        outb(MODEM_CTRL, 0x0B); // DTR, RTS, OUT2
    }
}

#[unsafe(no_mangle)]
extern "C" fn serial_putchar(c: c_char) {
    if c as u8 == b'\n' {
        serial_putchar(b'\r' as c_char); // terminals expect CRLF
    }
    // SAFETY: bit 5 of the line status says the chip can take another byte.
    unsafe {
        while inb(LINE_STATUS) & 0x20 == 0 {}
        outb(DATA, c as u8);
    }
}
