// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// console.rs — everything the kernel prints passes through here.
//
// Formatting is core::fmt's job. This file decides where the text goes, and in
// which colour. It holds no buffer, and keeps interrupts off while it is inside
// a device, so it can be used at any moment: from an interrupt handler, or from
// a panic in the middle of another message.

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicU8, Ordering};

use crate::arch;

/// Output channels, one bit each.
pub const SCREEN: u8 = 1 << 0;
pub const SERIAL: u8 = 1 << 1;
pub const ALL: u8 = SCREEN | SERIAL;

static CHANNELS: AtomicU8 = AtomicU8::new(ALL);

/// Chooses the channels, and returns the previous choice to put back.
pub fn set_channels(channels: u8) -> u8 {
    CHANNELS.swap(channels, Ordering::Relaxed)
}

fn has(channel: u8) -> bool {
    CHANNELS.load(Ordering::Relaxed) & channel != 0
}

/// The colours in use, out of the 16 a text screen has, with its numbering.
#[derive(Clone, Copy)]
pub enum Color {
    LightGrey = 7,
    LightCyan = 11,
    LightRed = 12,
}

impl Color {
    /// The same colour for the terminal behind the serial port.
    fn ansi(self) -> &'static str {
        match self {
            Color::LightGrey => "\x1b[37m",
            Color::LightCyan => "\x1b[96m",
            Color::LightRed => "\x1b[91m",
        }
    }
}

pub struct Console;

impl Write for Console {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            // One byte at a time: a long text over a slow serial line must not
            // keep the timer waiting.
            let irq = arch::irq_save();
            if has(SCREEN) {
                arch::screen_put(b);
            }
            if has(SERIAL) {
                arch::serial_put(b);
            }
            arch::irq_restore(irq);
        }
        Ok(())
    }
}

fn change_color(screen: Color, serial: &str) {
    let irq = arch::irq_save();
    arch::screen_color(screen as u8);
    if has(SERIAL) {
        serial.bytes().for_each(arch::serial_put);
    }
    arch::irq_restore(irq);
}

pub fn set_color(color: Color) {
    change_color(color, color.ansi());
}

/// Prints in one colour, then goes back to the normal one.
pub fn colored(color: Color, text: fmt::Arguments) {
    set_color(color);
    let _ = Console.write_fmt(text); // write_str() above never fails
    change_color(Color::LightGrey, "\x1b[0m");
}

macro_rules! kprint {
    ($($arg:tt)*) => {{
        use core::fmt::Write;
        let _ = write!($crate::console::Console, $($arg)*);
    }};
}
pub(crate) use kprint;

macro_rules! kinfo {
    ($($arg:tt)*) => {{
        $crate::console::colored($crate::console::Color::LightGrey, format_args!("[ INFO ] "));
        $crate::console::kprint!($($arg)*);
    }};
}
pub(crate) use kinfo;

macro_rules! kerr {
    ($($arg:tt)*) => {{
        $crate::console::colored($crate::console::Color::LightRed, format_args!("[ ERR  ] "));
        $crate::console::kprint!($($arg)*);
    }};
}
pub(crate) use kerr;
