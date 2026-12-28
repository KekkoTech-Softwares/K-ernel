// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// system.rs — what a program can ask the kernel, and how. Each program includes it.
//
// A call has a number and up to two arguments; the answer is a status, 0 when all
// went well, and a value. The numbers are the ones of kernel/syscall.rs.
#![allow(dead_code)] // no program uses all of it

use core::arch::asm;
use core::fmt::{self, Write};

const SAY: u64 = 1;
const END: u64 = 2;
const NAP: u64 = 3;
const CLOCK: u64 = 4;
const KEY: u64 = 5;

pub fn call(number: u64, a: u64, b: u64) -> (u64, u64) {
    let (status, value);
    // SAFETY: the kernel touches the two answers and nothing else.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        asm!("int 48", inout("rax") number => status, in("rdi") a, in("rsi") b, out("rdx") value);
    }
    // SAFETY: as above.
    #[cfg(target_arch = "aarch64")]
    unsafe {
        asm!("svc #0", in("x8") number, inout("x0") a => status, inout("x1") b => value);
    }
    (status, value)
}

/// Ends the program. 0 says that all went well.
pub fn end(code: u64) -> ! {
    call(END, code, 0);
    unreachable!()
}

/// Sleeps for at least that long.
pub fn nap(milliseconds: u64) {
    call(NAP, milliseconds, 0);
}

/// Milliseconds since the machine started.
pub fn clock() -> u64 {
    call(CLOCK, 0, 0).1
}

/// Waits for a key.
pub fn key() -> char {
    char::from_u32(call(KEY, 0, 0).1 as u32).unwrap_or('?')
}

pub struct Out;

impl Write for Out {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        // The most the kernel takes in one go. A character cut in half shows as ?.
        for part in s.as_bytes().chunks(4096) {
            call(SAY, part.as_ptr() as u64, part.len() as u64);
        }
        Ok(())
    }
}

#[macro_export]
macro_rules! say {
    ($($arg:tt)*) => {{
        use core::fmt::Write;
        let _ = writeln!($crate::system::Out, $($arg)*);
    }};
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let _ = writeln!(Out, "panic: {}", info.message());
    end(101)
}
