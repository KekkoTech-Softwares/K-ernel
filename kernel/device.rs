// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// device.rs — what drivers share: registers, memory a device can reach, and waiting.

use crate::arch;
use crate::mm::paging::{map_registers, phys_to_virt};
use crate::mm::pmm::{self, FRAME_SIZE};

/// The registers of a device. Every access is checked against their size, which the
/// device itself has declared.
pub struct Registers {
    at: u64,
    len: u64,
}

impl Registers {
    /// None: it is not a place for registers, or there is no memory to map them.
    pub fn map(phys: u64, len: u64) -> Option<Self> {
        Some(Registers { at: map_registers(phys, len)? as u64, len })
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    fn address(&self, offset: u64) -> *mut u32 {
        assert!(offset.is_multiple_of(4) && offset + 4 <= self.len, "device: no register {offset:#x}");
        (self.at + offset) as *mut u32
    }

    pub fn read(&self, offset: u64) -> u32 {
        // SAFETY: mapped by map(), and within it.
        unsafe { self.address(offset).read_volatile() }
    }

    /// What was written to memory before this, the device can see after it.
    pub fn write(&self, offset: u64, value: u32) {
        arch::device_barrier();
        // SAFETY: as above. What it does is up to the driver, that knows the device.
        unsafe { self.address(offset).write_volatile(value) }
    }

    /// Two halves, the lower one first: not every device takes 64 bits at once.
    pub fn read64(&self, offset: u64) -> u64 {
        self.read(offset) as u64 | (self.read(offset + 4) as u64) << 32
    }

    pub fn write64(&self, offset: u64, value: u64) {
        self.write(offset, value as u32);
        self.write(offset + 4, (value >> 32) as u32);
    }
}

/// Memory for a device to read and write by itself.
/// Given back only with free(): a driver that gave up cannot know whether its device is
/// done writing.
pub struct Dma {
    phys: u64,
    at: u64,
    len: usize,
}

impl Dma {
    /// Whole frames, one after the other, full of zeroes. `below` is the end of what the
    /// device can reach.
    pub fn new(frames: usize, below: u64) -> Option<Self> {
        let phys = pmm::alloc_contig(frames, 1)?;
        let len = frames * FRAME_SIZE as usize;
        let at = phys_to_virt(phys, len as u64).filter(|_| phys + len as u64 <= below);
        let Some(at) = at else {
            pmm::free_contig(phys, frames);
            return None;
        };
        // SAFETY: just allocated, and as long as this.
        unsafe { at.write_bytes(0, len) };
        Some(Dma { phys, at: at as u64, len })
    }

    /// The device has let go of it, for certain.
    pub fn free(self) {
        pmm::free_contig(self.phys, self.len / FRAME_SIZE as usize);
    }

    /// The address the device wants.
    pub fn phys(&self, offset: usize) -> u64 {
        assert!(offset < self.len);
        self.phys + offset as u64
    }

    fn address<T>(&self, offset: usize) -> *mut T {
        assert!(offset.is_multiple_of(size_of::<T>()) && offset + size_of::<T>() <= self.len);
        (self.at + offset as u64) as *mut T
    }

    pub fn read(&self, offset: usize) -> u32 {
        // SAFETY: ours, in range and aligned. Volatile: the device writes there too.
        unsafe { self.address::<u32>(offset).read_volatile() }
    }

    pub fn write(&self, offset: usize, value: u32) {
        // SAFETY: as above.
        unsafe { self.address::<u32>(offset).write_volatile(value) }
    }

    pub fn fill(&self, offset: usize, from: &[u8]) {
        assert!(offset + from.len() <= self.len);
        for (i, &byte) in from.iter().enumerate() {
            // SAFETY: in range, and ours.
            unsafe { ((self.at + (offset + i) as u64) as *mut u8).write_volatile(byte) };
        }
    }

    /// Copies out what the device has written, once it says it is done.
    pub fn copy(&self, offset: usize, into: &mut [u8]) {
        arch::device_barrier();
        assert!(offset + into.len() <= self.len);
        for (i, byte) in into.iter_mut().enumerate() {
            // SAFETY: in range. Volatile: a device that lies about being done must not
            // be able to do more than give wrong bytes.
            *byte = unsafe { ((self.at + (offset + i) as u64) as *const u8).read_volatile() };
        }
    }
}

/// Waits for something, for so many ticks at most. False: it did not happen.
// ponytail: keeps asking, and the other tasks get their turns from the timer. Sleeping
// until the device interrupts, when there is something better to do meanwhile.
pub fn wait(ticks: u64, done: impl Fn() -> bool) -> bool {
    assert!(arch::irq_enabled(), "device: waiting without a clock");
    let end = arch::timer_ticks() + ticks + 1;
    while !done() {
        if arch::timer_ticks() > end {
            return done();
        }
        core::hint::spin_loop();
    }
    true
}
