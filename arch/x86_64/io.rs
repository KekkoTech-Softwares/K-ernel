// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// io.rs — port I/O. x86 is alone in having it, so it stays in here.

use core::arch::asm;

/// # Safety
/// Writing a port can do anything the device behind it can do.
pub unsafe fn outb(port: u16, value: u8) {
    unsafe { asm!("out dx, al", in("dx") port, in("al") value, options(nostack, preserves_flags)) }
}

/// # Safety
/// Reading has side effects too, on some devices.
pub unsafe fn inb(port: u16) -> u8 {
    let value;
    unsafe { asm!("in al, dx", in("dx") port, out("al") value, options(nostack, preserves_flags)) }
    value
}

/// # Safety
/// As `outb`.
pub unsafe fn outw(port: u16, value: u16) {
    unsafe { asm!("out dx, ax", in("dx") port, in("ax") value, options(nostack, preserves_flags)) }
}

/// # Safety
/// As `inb`.
pub unsafe fn inw(port: u16) -> u16 {
    let value;
    unsafe { asm!("in ax, dx", in("dx") port, out("ax") value, options(nostack, preserves_flags)) }
    value
}

/// # Safety
/// As `outb`.
pub unsafe fn outl(port: u16, value: u32) {
    unsafe { asm!("out dx, eax", in("dx") port, in("eax") value, options(nostack, preserves_flags)) }
}

/// # Safety
/// As `inb`.
pub unsafe fn inl(port: u16) -> u32 {
    let value;
    unsafe { asm!("in eax, dx", in("dx") port, out("eax") value, options(nostack, preserves_flags)) }
    value
}

/// `outb`, then one idle bus cycle. ISA-era parts (8259, 8254) drop the second
/// of two back-to-back writes. Port 0x80 is the POST diagnostic latch, unused
/// after the BIOS, so writing there only takes time.
///
/// # Safety
/// Same as `outb`.
pub unsafe fn outb_wait(port: u16, value: u8) {
    unsafe {
        outb(port, value);
        outb(0x80, 0);
    }
}
