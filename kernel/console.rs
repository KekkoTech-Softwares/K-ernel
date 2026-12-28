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
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use crate::arch;
use crate::lock::Lock;

/// Output channels, one bit each.
pub const SCREEN: u8 = 1 << 0;
pub const SERIAL: u8 = 1 << 1;
/// Memory, for log(): what the boot said, and what the self tests had to add.
pub const LOG: u8 = 1 << 2;
pub const DETAILS: u8 = 1 << 3;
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
    Yellow = 14,
}

impl Color {
    /// The same colour for the terminal behind the serial port.
    fn ansi(self) -> &'static str {
        match self {
            Color::LightGrey => "\x1b[37m",
            Color::LightCyan => "\x1b[96m",
            Color::LightRed => "\x1b[91m",
            Color::Yellow => "\x1b[93m",
        }
    }
}

/// What was printed on LOG or on DETAILS.
// ponytail: full means full, the end is lost. The boot needs a third of it.
struct Text {
    bytes: [u8; SIZE],
    len: usize,
}

const SIZE: usize = 8192;
static TEXTS: [(u8, Lock<Text>); 2] = [
    (LOG, Lock::new(Text { bytes: [0; SIZE], len: 0 })),
    (DETAILS, Lock::new(Text { bytes: [0; SIZE], len: 0 })),
];

impl Text {
    fn push(&mut self, c: char) {
        if let Some(free) = self.bytes[self.len..].get_mut(..c.len_utf8()) {
            self.len += c.encode_utf8(free).len();
        }
    }
}

/// `channel` is LOG or DETAILS.
pub fn log(channel: u8) -> String {
    // Room made before the lock: its holder does nothing but copy.
    let mut bytes = alloc::vec![0; SIZE];
    for (_, text) in TEXTS.iter().filter(|t| t.0 == channel) {
        let len = text.with(|t| {
            bytes.copy_from_slice(&t.bytes);
            t.len
        });
        bytes.truncate(len);
    }
    String::from_utf8(bytes).unwrap_or_default() // whole characters: never fails
}

/// A change to the screen, and the same one for a terminal.
fn control(screen: fn(), serial: &str) {
    let irq = arch::irq_save();
    screen();
    if has(SERIAL) {
        serial.bytes().for_each(arch::serial_put);
    }
    arch::irq_restore(irq);
}

pub fn clear() {
    control(arch::screen_clear, "\x1b[2J\x1b[H");
}

/// Back to the top left corner, to write over what is there.
pub fn home() {
    control(arch::screen_home, "\x1b[H");
}

/// To the start of the next row, without ever scrolling: on a terminal too short that
/// would move the page up, and the next time it is drawn it would not fall on itself.
pub fn next_row() {
    control(|| arch::screen_put('\n'), "\r\x1b[B");
}

static PAGE_OPEN: AtomicBool = AtomicBool::new(false);

/// Opens an empty page over everything, or closes it and all is as it was. The
/// cursor hides while it is open.
pub fn page(open: bool) {
    if PAGE_OPEN.swap(open, Ordering::Relaxed) == open {
        return;
    }
    if open {
        control(|| arch::screen_page(true), "\x1b[?1049h\x1b[?25l\x1b[2J\x1b[H");
    } else {
        control(|| arch::screen_page(false), "\x1b[?25h\x1b[?1049l");
    }
}

/// For who is about to say why the kernel dies: on the devices alone, and not on a
/// page that vanishes with the terminal's alternate screen.
pub fn last_words() {
    set_channels(DEVICES);
    page(false);
}

static ERRORS: AtomicBool = AtomicBool::new(false);

/// kerr!() was used.
pub fn note_error() {
    ERRORS.store(true, Ordering::Relaxed);
}

pub fn had_errors() -> bool {
    ERRORS.load(Ordering::Relaxed)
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
            for (_, text) in TEXTS.iter().filter(|t| has(t.0)) {
                text.with(|t| t.push(c));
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
        $crate::console::note_error();
        $crate::console::colored($crate::console::Color::LightRed, format_args!("[ ERR  ] "));
        $crate::console::kprint!($($arg)*);
    }};
}
pub(crate) use kerr;
