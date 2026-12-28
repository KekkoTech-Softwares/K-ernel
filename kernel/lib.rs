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

use core::ffi::{c_char, c_int};
use core::panic::PanicInfo;

mod mm;
mod multiboot;

unsafe extern "C" {
    fn kpanic(fmt: *const c_char, ...) -> !;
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

// Every Rust panic (failed bounds check, overflow, unwrap) ends in the same
// place as a C one. Only the location is printed: formatting the message would
// drag core::fmt through a path that must work when nothing else does.
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    let (file, line) = match info.location() {
        Some(l) => (l.file_as_c_str(), l.line()),
        None => (c"?", 0),
    };
    // SAFETY: the format matches the arguments, and file is NUL-terminated.
    unsafe { kpanic(c"rust: %s:%u".as_ptr(), file.as_ptr(), line) }
}
