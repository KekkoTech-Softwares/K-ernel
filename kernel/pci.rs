// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// pci.rs — finding the devices of the machine, and their registers.
//
// Each has 256 bytes that say what it is, which arch/ knows how to reach, and up to six
// windows (BARs) where its registers are. On a PC the firmware has already placed them;
// on an ARM machine without one it is up to us, in the range the device tree sets aside.

use alloc::vec::Vec;
use core::ops::Range;

use crate::arch;
use crate::device::Registers;
use crate::ktest::kcheck;
use crate::lock::Lock;

const COMMAND: u32 = 0x04;
const MEMORY: u32 = 1 << 1;
const BUS_MASTER: u32 = 1 << 2;
const NO_INTERRUPT: u32 = 1 << 10;
const HAS_LIST: u32 = 1 << 20;
const LIST: u32 = 0x34;
const CLASS: u32 = 0x08;
const HEADER: u32 = 0x0C;
const BARS: u32 = 0x10;

pub struct Device {
    /// Bus, slot and function, as in the first 20 bits of an ECAM address.
    at: u32,
    /// Class, subclass and programming interface, a byte each.
    pub class: u32,
}

/// Every device there is.
// ponytail: only the buses that somebody has numbered. On ARM that is the first one:
// bridges are ours to set up there, when a machine has something behind them.
pub fn scan() -> Vec<Device> {
    let mut found = Vec::new();
    for slot in 0..arch::PCI_BUSES * 32 {
        for function in 0..8 {
            let at = slot << 3 | function;
            if arch::pci_read(at, 0) & 0xFFFF == 0xFFFF {
                if function == 0 {
                    break; // the first is always there, if there is any
                }
                continue;
            }
            found.push(Device { at, class: arch::pci_read(at, CLASS) >> 8 });
            let several = arch::pci_read(at, HEADER) & 1 << 23 != 0;
            if function == 0 && !several {
                break;
            }
        }
    }
    found
}

/// What a BAR says when all ones are written to it: the bits that stay zero are its size.
/// None: not memory, or not there.
fn size(low: u32, high: u32) -> Option<u64> {
    let mask = match low & 0b111 {
        0b000 => (low & !0xF) as u64 | 0xFFFF_FFFF << 32,
        0b100 => (low & !0xF) as u64 | (high as u64) << 32,
        _ => return None, // ports, or a kind that is no longer made
    };
    let size = (!mask).wrapping_add(1);
    (low & !0xF != 0 || high != 0 && low & 0b100 != 0).then_some(size).filter(|s| s.is_power_of_two())
}

/// The next free place for `size` bytes, aligned as much.
fn place(free: &mut Range<u64>, size: u64) -> Option<u64> {
    let at = free.start.checked_next_multiple_of(size)?;
    let end = at.checked_add(size).filter(|&end| end <= free.end)?;
    free.start = end;
    Some(at)
}

impl Device {
    /// One of the registers that each maker uses in its own way, from 0x40 on.
    pub fn read_own(&self, register: u32) -> u32 {
        arch::pci_read(self.at, register)
    }

    pub fn write_own(&self, register: u32, value: u32) {
        assert!((0x40..0x100).contains(&register));
        arch::pci_write(self.at, register, value);
    }

    /// Hands off the memory, and not a word: whatever the firmware had it do, that memory
    /// is now somebody else's. First thing, and last if it is of no use.
    pub fn quiet(&self) {
        // The upper half are flags that writing a one would clear.
        let command = arch::pci_read(self.at, COMMAND);
        arch::pci_write(self.at, COMMAND, command & 0xFFFF & !BUS_MASTER | NO_INTERRUPT);
        // Interrupts sent as messages have a switch of their own, in a list.
        let mut next = if command & HAS_LIST != 0 { arch::pci_read(self.at, LIST) } else { 0 };
        for _ in 0..48 {
            let at = next & 0xFC;
            if at < 0x40 {
                break;
            }
            let entry = arch::pci_read(self.at, at);
            match entry & 0xFF {
                0x05 => arch::pci_write(self.at, at, entry & !(1 << 16)), // MSI
                0x11 => arch::pci_write(self.at, at, entry & !(1 << 31)), // MSI-X
                _ => {}
            }
            next = entry >> 8;
        }
    }

    /// Lets it use memory by itself: once it only knows of ours.
    pub fn allow_dma(&self) {
        let command = arch::pci_read(self.at, COMMAND) & 0xFFFF;
        arch::pci_write(self.at, COMMAND, command | BUS_MASTER);
    }

    /// The registers behind BAR `index`, and it answers there from now on.
    pub fn registers(&self, index: u32) -> Option<Registers> {
        static FREE: Lock<Option<Range<u64>>> = Lock::new(None);
        let low = BARS + 4 * index;
        let read = |register| arch::pci_read(self.at, register);
        let write = |register, value| arch::pci_write(self.at, register, value);

        let command = read(COMMAND) & 0xFFFF;
        let (old_low, old_high) = (read(low), read(low + 4));
        if old_low & 1 != 0 {
            return None; // ports
        }
        let wide = old_low & 0b111 == 0b100 && index < 5;
        // Not listening meanwhile, or it would answer at the wrong addresses.
        write(COMMAND, command & !MEMORY);
        write(low, u32::MAX);
        let mut size_high = 0;
        if wide {
            write(low + 4, u32::MAX);
            size_high = read(low + 4);
        }
        let size = size(read(low), size_high);

        let mut address = (old_low & !0xF) as u64 | if wide { (old_high as u64) << 32 } else { 0 };
        if let Some(size) = size
            && address == 0
        {
            address = FREE.with(|f| place(f.get_or_insert_with(arch::pci_window), size)).unwrap_or(0);
        }
        write(low, address as u32);
        if wide {
            write(low + 4, (address >> 32) as u32);
        }
        let registers = size.filter(|_| address != 0).and_then(|s| Registers::map(address, s));
        write(COMMAND, if registers.is_some() { command | MEMORY } else { command });
        registers
    }
}

pub fn test() {
    kcheck!(size(0xFFFF_F000, 0) == Some(0x1000));
    kcheck!(size(0xFFFF_C004, 0xFFFF_FFFF) == Some(0x4000));
    kcheck!(size(0x0000_0004, 0xFFFF_FFFE) == Some(0x2_0000_0000)); // 8 GiB
    kcheck!(size(0xFFFF_FF01, 0).is_none() && size(0, 0).is_none() && size(4, 0).is_none());
    kcheck!(size(0xFFF0_F000, 0).is_none()); // a hole: no such size

    let mut free = 0x1000_0000..0x1001_0000;
    kcheck!(place(&mut free, 0x100) == Some(0x1000_0000));
    kcheck!(place(&mut free, 0x4000) == Some(0x1000_4000));
    kcheck!(place(&mut free, 0x1_0000).is_none() && place(&mut free, 0x8000) == Some(0x1000_8000));
    kcheck!(place(&mut free, 0x1000).is_none() && place(&mut (0..0), 1).is_none());
}
