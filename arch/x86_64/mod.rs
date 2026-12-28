// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// mod.rs — x86-64: what the rest of the kernel may ask of this machine.
//
// The `pub` items of this file are the whole interface: a second architecture
// provides the same ones. Every submodule is private, so generic code cannot
// reach a port or a descriptor even by mistake.

use core::arch::{asm, global_asm};

mod gdt;
mod idt;
mod io;
mod pic;
mod pit;
mod serial;
mod tests;
mod vga;

use crate::ktest::Suite;

pub use pit::{init as timer_init, ticks as timer_ticks};
pub use serial::put as serial_put;
pub use vga::{put as screen_put, set_color as screen_color};

global_asm!(include_str!("boot.s"));

pub const TESTS: &[Suite] = &[
    ("cpu", tests::cpu),
    ("gdt", tests::gdt),
    ("pic", tests::pic),
    ("idt", tests::idt),
    ("pit", tests::pit),
];

/// Where the kernel image is linked. Same value as in linker.ld.
const KERNEL_BASE: u64 = 0xFFFF_FFFF_8000_0000;
/// Where boot.s maps physical memory, and how much of it.
const DIRECT_MAP: u64 = 0xFFFF_8000_0000_0000;
const DIRECT_MAP_SIZE: u64 = 4 << 30;

unsafe extern "C" {
    // Not variables: the linker script gives these two names an address.
    static kernel_start: u8;
    static kernel_end: u8;
}

/// The physical range of the kernel image, .bss and boot stack included.
pub fn kernel_image() -> (u64, u64) {
    (
        (&raw const kernel_start) as u64 - KERNEL_BASE,
        (&raw const kernel_end) as u64 - KERNEL_BASE,
    )
}

/// The address to use to reach `len` bytes of physical memory, or None where
/// nothing is mapped. The pointer is valid, what it points to may not be RAM.
pub fn phys_to_virt(phys: u64, len: u64) -> Option<*mut u8> {
    (phys.checked_add(len)? <= DIRECT_MAP_SIZE).then_some((DIRECT_MAP + phys) as *mut u8)
}

/// Once, first thing. The console works from here on.
pub fn init() {
    serial::init();
    vga::init();
    gdt::init();
    // The PIC before the IDT: out of reset it raises vectors 8-15, which are
    // CPU exceptions. By the time a gate exists, every line is masked and moved.
    pic::remap();
    idt::init();
}

// None of these three says nomem: that is what keeps the compiler from moving
// a memory access across them.
pub fn irq_enable() {
    // SAFETY: init() installed a gate for every line that can fire.
    unsafe { asm!("sti", options(nostack)) }
}

pub fn irq_disable() {
    // SAFETY: only makes the CPU deafer.
    unsafe { asm!("cli", options(nostack)) }
}

/// Stops the CPU until the next interrupt. With interrupts off, for good.
pub fn halt() {
    // SAFETY: touches nothing.
    unsafe { asm!("hlt", options(nostack)) }
}
