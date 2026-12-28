// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// console.rs — everything the kernel prints passes through here.
//
// Formatting is core::fmt's job. This file decides where the text goes, and in
// which colour. It keeps interrupts off while it is inside a device, so it can be
// used at any moment: from an interrupt handler, or, on the DEVICES alone, from a
// panic in the middle of another message.

use alloc::string::String;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicU8, Ordering};

use crate::arch;
use crate::lock::Lock;

/// Output channels, one bit each.
pub const SCREEN: u8 = 1 << 0;
pub const SERIAL: u8 = 1 << 1;
/// Memory: what log() gives back.
pub const LOG: u8 = 1 << 2;
/// For whoever may have cut in on anything: the log has a lock, these have not.
pub const DEVICES: u8 = SCREEN | SERIAL;
pub const ALL: u8 = DEVICES | LOG;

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

/// What was printed on the LOG channel.
// ponytail: full means full, the end is lost. The boot needs a third of it.
struct Text {
    bytes: [u8; 8192],
    len: usize,
}

static TEXT: Lock<Text> = Lock::new(Text { bytes: [0; 8192], len: 0 });

impl Text {
    fn push(&mut self, c: char) {
        if let Some(free) = self.bytes[self.len..].get_mut(..c.len_utf8()) {
            self.len += c.encode_utf8(free).len();
        }
    }
}

pub fn log() -> String {
    // Room made before the lock: its holder does nothing but copy.
    let mut bytes = alloc::vec![0; 8192];
    let len = TEXT.with(|t| {
        bytes.copy_from_slice(&t.bytes);
        t.len
    });
    bytes.truncate(len);
    String::from_utf8(bytes).unwrap_or_default() // whole characters: never fails
}

pub fn clear() {
    let irq = arch::irq_save();
    arch::screen_clear();
    if has(SERIAL) {
        "\x1b[2J\x1b[H".bytes().for_each(arch::serial_put);
    }
    arch::irq_restore(irq);
}

pub struct Console;

impl Write for Console {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.chars() {
            // One at a time: a long text over a slow serial line must not keep the
            // timer waiting.
            let irq = arch::irq_save();
            if has(SCREEN) {
                arch::screen_put(c);
            }
            if has(SERIAL) {
                c.encode_utf8(&mut [0; 4]).bytes().for_each(arch::serial_put);
            }
            if has(LOG) {
                TEXT.with(|t| t.push(c));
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

/// Opens a block of the boot page.
pub fn section(title: &str) {
    colored(Color::LightCyan, format_args!("\n{title}\n"));
}

/// One line of it: what, and how it is.
macro_rules! krow {
    ($what:expr, $($arg:tt)*) => {{
        $crate::console::kprint!("  {:<12}", $what);
        $crate::console::kprint!($($arg)*);
        $crate::console::kprint!("\n");
    }};
}
pub(crate) use krow;

macro_rules! kerr {
    ($($arg:tt)*) => {{
        $crate::console::colored($crate::console::Color::LightRed, format_args!("[ ERR  ] "));
        $crate::console::kprint!($($arg)*);
    }};
}
pub(crate) use kerr;
