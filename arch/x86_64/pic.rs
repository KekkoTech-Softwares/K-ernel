// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// pic.rs — the pair of 8259A interrupt controllers.
//
// The second one (slave, lines 8-15) has no wire to the CPU: it signals by
// raising line 2 of the first (master).

use super::io::{inb, outb, outb_wait};

// PC/AT wiring. Command port, then data port, which is the mask register once
// the chip is initialised.
const MASTER: u16 = 0x20;
const SLAVE: u16 = 0xA0;

pub const LINES: usize = 16;
/// First vector past the 32 the CPU keeps for its own exceptions.
pub const VECTOR_BASE: usize = 32;
pub const CASCADE: usize = 2;

const EOI: u8 = 0x20;
/// OCW3: the next read of the command port returns the in-service register.
const READ_IN_SERVICE: u8 = 0x0B;

/// Moves the lines to vectors 32-47 and masks all of them. A line is opened
/// later, by whoever can serve it.
pub fn remap() {
    // SAFETY: the initialisation sequence of the 8259A datasheet, ICW1 to ICW4,
    // with interrupts off.
    unsafe {
        outb_wait(MASTER, 0x11); // ICW1: start, a fourth word will follow
        outb_wait(SLAVE, 0x11);
        outb_wait(MASTER + 1, VECTOR_BASE as u8); // ICW2: first vector
        outb_wait(SLAVE + 1, VECTOR_BASE as u8 + 8);
        outb_wait(MASTER + 1, 1 << CASCADE); // ICW3: a bitmap for the master...
        outb_wait(SLAVE + 1, CASCADE as u8); // ...a plain number for the slave
        outb_wait(MASTER + 1, 0x01); // ICW4: 8086 mode
        outb_wait(SLAVE + 1, 0x01);
        outb(MASTER + 1, 0xFF);
        outb(SLAVE + 1, 0xFF);
    }
}

pub fn masks() -> u16 {
    // SAFETY: reading a mask register changes nothing.
    unsafe { u16::from_le_bytes([inb(MASTER + 1), inb(SLAVE + 1)]) }
}

/// Lines being served right now.
pub fn in_service() -> u16 {
    // SAFETY: OCW3 only selects what the command port reads back.
    unsafe {
        outb(MASTER, READ_IN_SERVICE);
        outb(SLAVE, READ_IN_SERVICE);
        u16::from_le_bytes([inb(MASTER), inb(SLAVE)])
    }
}

/// Port and bit of a line. Out of range is a bug in the caller: without the
/// check line 16 would be the timer.
fn locate(irq: usize) -> (u16, u8) {
    assert!(irq < LINES, "pic: line {irq} does not exist");
    (if irq < 8 { MASTER } else { SLAVE }, 1 << (irq % 8))
}

pub fn mask(irq: usize) {
    let (chip, bit) = locate(irq);
    // SAFETY: closes one line and leaves the other seven as they were.
    unsafe { outb(chip + 1, inb(chip + 1) | bit) }
}

pub fn unmask(irq: usize) {
    let (chip, bit) = locate(irq);
    // SAFETY: opens one line; its vector has a gate.
    unsafe { outb(chip + 1, inb(chip + 1) & !bit) }
    // Without the cascade a slave line reads as enabled and stays silent.
    if chip == SLAVE {
        unmask(CASCADE);
    }
}

/// The last line of each chip is also what it answers when a request vanishes
/// before the CPU asks for it. The difference: nothing is in service.
pub fn is_spurious(irq: usize) -> bool {
    irq % 8 == 7 && in_service() & 1 << irq == 0
}

/// End of interrupt. A slave line is in service on both chips. A spurious one on
/// neither, and acknowledging it would end somebody else's interrupt; except
/// that a spurious 15 did go through the master's cascade.
pub fn eoi(irq: usize) {
    let (chip, _) = locate(irq);
    let spurious = is_spurious(irq);
    // SAFETY: only ends what the checks above say is in service.
    unsafe {
        if chip == SLAVE && !spurious {
            outb(SLAVE, EOI);
        }
        if chip == SLAVE || !spurious {
            outb(MASTER, EOI);
        }
    }
}
