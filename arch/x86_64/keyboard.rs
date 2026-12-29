// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// keyboard.rs — PS/2 keyboard, through the 8042 controller.
//
// The controller translates to "scan code set 1", what kernel/keyboard.rs wants.

use super::idt::irq_register;
use super::io::{inb, outb};
use crate::console::krow;
use crate::keyboard;

const IRQ: usize = 1;
const DATA: u16 = 0x60;
const STATUS: u16 = 0x64; // reading
const COMMAND: u16 = 0x64; // writing

const OUTPUT_FULL: u8 = 1 << 0;
const INPUT_FULL: u8 = 1 << 1;
const FROM_MOUSE: u8 = 1 << 5;

/// Every PC since the AT has the CPU's reset wired to a pin of this controller.
pub fn reset_cpu() {
    let _ = command(0xFE);
}

fn on_interrupt() {
    // SAFETY: reading takes the byte away, and it is ours to take.
    let (status, byte) = unsafe { (inb(STATUS), inb(DATA)) };
    if status & (OUTPUT_FULL | FROM_MOUSE) == OUTPUT_FULL {
        keyboard::feed(byte);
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
        Some(()) => {
            keyboard::announce();
            irq_register(IRQ, on_interrupt);
        }
        // Nothing wrong with it: the recent ones have only USB.
        None => krow!("keyboard", "no PS/2 controller, only USB"),
    }
}
