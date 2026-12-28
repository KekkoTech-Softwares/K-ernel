// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// lib.rs — root of the Rust half of the kernel, linked next to the C one.
//
// Rust is used where a mistake would be a memory bug: parsing data the kernel
// did not write, and deciding who owns which memory. `unsafe` is confined to
// the edges (raw pointers from the bootloader, calls into C); everything
// behind them is safe code, with overflow checks on in release too.

#![no_std]

use core::cell::UnsafeCell;
use core::ffi::{CStr, c_char, c_int, c_uint};
use core::fmt::{self, Write};
use core::panic::PanicInfo;

#[cfg(target_arch = "x86_64")]
#[path = "../arch/x86_64/mod.rs"]
mod arch;
mod mm;
mod multiboot;

unsafe extern "C" {
    fn kpanic(fmt: *const c_char, ...) -> !;
    fn kputchar(c: c_char);
    fn kout_detach_sink();
    fn kout_set(channels: c_uint);
    fn kset_color(fg: c_uint, bg: c_uint);
    fn ktest_check(ok: c_int, file: *const c_char, line: c_int, expr: *const c_char);
}

// KCHECK for suites written in Rust. Same contract as the macro in ktest.h.
macro_rules! kcheck {
    ($cond:expr) => {{
        // Outside the unsafe block, or a check could hide an unsafe operation.
        let ok = $cond as core::ffi::c_int;
        // SAFETY: both strings are NUL-terminated literals.
        unsafe {
            $crate::ktest_check(
                ok,
                concat!(file!(), "\0").as_ptr().cast(),
                line!() as core::ffi::c_int,
                concat!(stringify!($cond), "\0").as_ptr().cast(),
            )
        }
    }};
}
pub(crate) use kcheck;

/// A global without a lock, for state with a single owner: written at boot, or
/// by code that cannot be interrupted by another user of it. Every access goes
/// through a raw pointer, so each one has to say why it is safe.
// ponytail: one CPU only. Each of these needs a second look when SMP arrives.
pub(crate) struct RacyCell<T>(UnsafeCell<T>);

// SAFETY: the promise is made at each use of get(), not here.
unsafe impl<T> Sync for RacyCell<T> {}

impl<T> RacyCell<T> {
    pub const fn new(value: T) -> Self {
        RacyCell(UnsafeCell::new(value))
    }

    pub const fn get(&self) -> *mut T {
        self.0.get()
    }
}

/// The same output as kprintf(), for Rust formatting.
pub(crate) struct Console;

impl Write for Console {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            // SAFETY: takes any byte.
            unsafe { kputchar(b as c_char) }
        }
        Ok(())
    }
}

macro_rules! kprint {
    ($($arg:tt)*) => {{
        use core::fmt::Write;
        let _ = write!($crate::Console, $($arg)*); // the console never fails
    }};
}
pub(crate) use kprint;

/// Last words must reach every device, wherever the output was being sent, and
/// be noticed.
pub(crate) fn console_everywhere() {
    const LIGHT_RED: c_uint = 12; // enum vga_color in vga.h
    // SAFETY: three setters. All bits set means every channel there is.
    unsafe {
        kout_detach_sink();
        kout_set(c_uint::MAX);
        kset_color(LIGHT_RED, 0);
    }
}

/// A line of text for C: always NUL-terminated, cut if too long.
struct Line {
    bytes: [u8; 256],
    len: usize,
}

impl Write for Line {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let room = &mut self.bytes[self.len..255];
        let n = s.len().min(room.len());
        room[..n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

// Every Rust panic (failed bounds check, overflow, assert) ends in the same
// place as a C one, and brings its message along.
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    let mut line = Line { bytes: [0; 256], len: 0 };
    let _ = write!(line, "{}", info.message());
    if let Some(l) = info.location() {
        let _ = write!(line, " [{}:{}]", l.file(), l.line());
    }
    let text = CStr::from_bytes_until_nul(&line.bytes).unwrap_or(c"?");
    // SAFETY: the format matches the argument, which is NUL-terminated.
    unsafe { kpanic(c"%s".as_ptr(), text.as_ptr()) }
}
