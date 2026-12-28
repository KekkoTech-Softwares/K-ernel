// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// keyboard.rs — PS/2 keyboard, through the 8042 controller. US layout.
//
// The controller translates to "scan code set 1": one byte per key, bit 7 set
// when it is released, 0xE0 in front of the keys added after 1984.

use super::idt::irq_register;
use super::io::{inb, outb};
use crate::console::kerr;
use crate::input;

const IRQ: usize = 1;
const DATA: u16 = 0x60;
const STATUS: u16 = 0x64; // reading
const COMMAND: u16 = 0x64; // writing

const OUTPUT_FULL: u8 = 1 << 0;
const INPUT_FULL: u8 = 1 << 1;
const FROM_MOUSE: u8 = 1 << 5;

/// By scan code; 0 is a key that writes nothing.
const PLAIN: &[u8; 0x54] = b"\0\x1b1234567890-=\x08\tqwertyuiop[]\n\0asdfghjkl;'`\0\\zxcvbnm,./\0*\0 \
\0\0\0\0\0\0\0\0\0\0\0\0\0789-456+1230.";
const SHIFTED: &[u8; 0x54] = b"\0\x1b!@#$%^&*()_+\x08\tQWERTYUIOP{}\n\0ASDFGHJKL:\"~\0|ZXCVBNM<>?\0*\0 \
\0\0\0\0\0\0\0\0\0\0\0\0\0789-456+1230.";

pub struct Decoder {
    left_shift: bool,
    right_shift: bool,
    control: bool,
    caps_lock: bool,
    /// The last byte was 0xE0.
    extended: bool,
    /// Bytes still to ignore: Pause sends 0xE1 and two more, twice.
    skip: u8,
}

impl Decoder {
    pub const fn new() -> Self {
        Decoder {
            left_shift: false,
            right_shift: false,
            control: false,
            caps_lock: false,
            extended: false,
            skip: 0,
        }
    }

    /// The character typed, if this byte completes one.
    pub fn feed(&mut self, byte: u8) -> Option<u8> {
        if self.skip > 0 {
            self.skip -= 1;
            return None;
        }
        let extended = core::mem::take(&mut self.extended);
        let (key, pressed) = (byte & 0x7F, byte & 0x80 == 0);
        match (byte, key) {
            (0xE0, _) => self.extended = true,
            (0xE1, _) => self.skip = 2,
            (_, 0x1D) => self.control = pressed,
            // Of the extended ones only these write: Enter and / of the keypad.
            // The others include shifts that nobody pressed.
            _ if extended && !matches!(key, 0x1C | 0x35) => {}
            (_, 0x2A) => self.left_shift = pressed,
            (_, 0x36) => self.right_shift = pressed,
            (0x3A, _) => self.caps_lock = !self.caps_lock,
            _ if pressed && !self.control => {
                let shift = (self.left_shift || self.right_shift) && !extended;
                let plain = *PLAIN.get(key as usize)?;
                let upper = shift != (self.caps_lock && plain.is_ascii_lowercase());
                let table = if upper { SHIFTED } else { PLAIN };
                return table.get(key as usize).copied().filter(|&c| c != 0);
            }
            _ => {}
        }
        None
    }
}

fn on_interrupt() {
    static DECODER: crate::lock::Lock<Decoder> = crate::lock::Lock::new(Decoder::new());
    // SAFETY: reading takes the byte away, and it is ours to take.
    let (status, byte) = unsafe { (inb(STATUS), inb(DATA)) };
    if status & OUTPUT_FULL != 0
        && status & FROM_MOUSE == 0
        && let Some(c) = DECODER.with(|d| d.feed(byte))
    {
        input::push(c);
    }
}

/// Waits until `bit` of the status is `set`. Bounded: there may be no controller.
fn wait(bit: u8, set: bool) -> Option<()> {
    // SAFETY: reading the status changes nothing.
    (0..100_000).find(|_| (unsafe { inb(STATUS) } & bit != 0) == set).map(|_| ())
}

fn command(byte: u8) -> Option<()> {
    wait(INPUT_FULL, false)?;
    // SAFETY: the controller is ready for it.
    unsafe { outb(COMMAND, byte) }
    Some(())
}

fn setup() -> Option<()> {
    // SAFETY (all of them): the documented sequence, on the controller's ports.
    if unsafe { inb(STATUS) } == 0xFF {
        return None; // nothing answers there
    }
    command(0xAD)?; // both devices quiet
    command(0xA7)?;
    for _ in 0..16 {
        // Whatever was typed at the firmware.
        if unsafe { inb(STATUS) } & OUTPUT_FULL == 0 {
            break;
        }
        unsafe { inb(DATA) };
    }
    command(0x20)?; // read the configuration
    wait(OUTPUT_FULL, true)?;
    let config = unsafe { inb(DATA) };
    // Interrupt and translation on, clock running; no interrupt from the mouse.
    let config = (config | 1 << 0 | 1 << 6) & !(1 << 1 | 1 << 4);
    command(0x60)?; // write it
    wait(INPUT_FULL, false)?;
    unsafe { outb(DATA, config) };
    command(0xAE) // the keyboard may talk
}

pub fn init() {
    match setup() {
        Some(()) => irq_register(IRQ, on_interrupt),
        None => kerr!("no PS/2 keyboard controller\n"),
    }
}
