// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// switch.rs — from one stack to another.

use alloc::boxed::Box;
use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::entry;
use crate::ktest::kcheck;

// Only what a function must preserve: the caller has already saved the rest. A task
// that was interrupted has all its registers further up, in the exception frame.
global_asm!(
    ".pushsection .text",
    "switch_stacks:",
    "sub sp, sp, #96",
    "stp x19, x20, [sp]",
    "stp x21, x22, [sp, #16]",
    "stp x23, x24, [sp, #32]",
    "stp x25, x26, [sp, #48]",
    "stp x27, x28, [sp, #64]",
    "stp x29, x30, [sp, #80]",
    "mov x9, sp",
    "str x9, [x0]",
    "mov sp, x1",
    "ldp x19, x20, [sp]",
    "ldp x21, x22, [sp, #16]",
    "ldp x23, x24, [sp, #32]",
    "ldp x25, x26, [sp, #48]",
    "ldp x27, x28, [sp, #64]",
    "ldp x29, x30, [sp, #80]",
    "add sp, sp, #96",
    "ret",
    ".popsection",
);

unsafe extern "C" {
    fn switch_stacks(save: *mut u64, load: u64);
}

/// Goes on from where `load` was saved; returns when somebody does the same with
/// what it leaves in `save`.
///
/// # Safety
/// Interrupts are off. `load` was saved here, or made by prepare_stack(), and is
/// used once. `space` is the memory of the program it belongs to, if any, and lives as
/// long as it does.
pub unsafe fn switch(save: *mut u64, load: u64, _stack_top: u64, space: Option<u64>) {
    // An exception from user mode lands on the kernel's own stack pointer, which is
    // this one: there is nobody else to tell.
    // SAFETY: per the caller.
    unsafe {
        entry::enter(space);
        switch_stacks(save, load);
    }
}

/// A stack that looks as if switch() had been called at the start of `entry`.
///
/// # Safety
/// The 96 bytes below `top` are mapped, and nobody is using them.
pub unsafe fn prepare_stack(top: u64, entry: extern "C" fn() -> !) -> u64 {
    let sp = top - 96;
    let mut registers = [0u64; 12];
    registers[11] = entry as usize as u64; // x30
    // SAFETY: per the caller; the top is aligned to 16.
    unsafe { (sp as *mut [u64; 12]).write(registers) }
    sp
}

/// There and back, with a value in every register that must survive the trip. The
/// compiler saves some of them on its own: whether these come back, only assembly
/// can tell.
pub fn test() {
    static HERE: AtomicU64 = AtomicU64::new(0);
    extern "C" fn away() -> ! {
        static NOWHERE: AtomicU64 = AtomicU64::new(0);
        // SAFETY: overwrites everything, and goes back to the stack saved below.
        unsafe {
            asm!(
                "mov x19, #-1", "mov x20, #-1", "mov x21, #-1", "mov x22, #-1", "mov x23, #-1", "mov x24, #-1",
                "mov x25, #-1", "mov x26, #-1", "mov x27, #-1", "mov x28, #-1", "mov x29, #-1",
                "bl switch_stacks",
                "brk #0",
                in("x0") NOWHERE.as_ptr(), in("x1") HERE.load(Relaxed),
                options(noreturn),
            )
        }
    }
    let mut stack = Box::new([0u128; 256]);
    let top = stack.as_mut_ptr_range().end as u64;
    // SAFETY: the end of a buffer that stays alive until away() has left it.
    let load = unsafe { prepare_stack(top, away) };
    let found: u64;
    // SAFETY: interrupts are still off at boot; what the compiler does not let us
    // declare is put back by hand.
    unsafe {
        asm!(
            "stp x19, x29, [sp, #-16]!",
            "mov x19, #1", "mov x20, #2", "mov x21, #3", "mov x22, #4", "mov x23, #5", "mov x24, #6",
            "mov x25, #7", "mov x26, #8", "mov x27, #9", "mov x28, #10", "mov x29, #11",
            "bl switch_stacks",
            // One hexadecimal digit each: a swap shows.
            "mov x0, x29",
            "add x0, x28, x0, lsl #4", "add x0, x27, x0, lsl #4", "add x0, x26, x0, lsl #4",
            "add x0, x25, x0, lsl #4", "add x0, x24, x0, lsl #4", "add x0, x23, x0, lsl #4",
            "add x0, x22, x0, lsl #4", "add x0, x21, x0, lsl #4", "add x0, x20, x0, lsl #4",
            "add x0, x19, x0, lsl #4",
            "ldp x19, x29, [sp], #16",
            inout("x0") HERE.as_ptr() => found, in("x1") load,
            out("x20") _, out("x21") _, out("x22") _, out("x23") _, out("x24") _, out("x25") _,
            out("x26") _, out("x27") _, out("x28") _,
            clobber_abi("C"),
        );
    }
    kcheck!(found == 0xBA9_8765_4321);
}
