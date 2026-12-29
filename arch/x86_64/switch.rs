// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// switch.rs — from one stack to another.

use alloc::boxed::Box;
use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::{entry, gdt};
use crate::ktest::kcheck;

// Only what a function must preserve: the caller has already saved the rest. A task
// that was interrupted has all its registers further up, in the interrupt frame.
global_asm!(
    ".pushsection .text",
    "switch_stacks:",
    "push rbp", "push rbx", "push r12", "push r13", "push r14", "push r15",
    "mov [rdi], rsp",
    "mov rsp, rsi",
    "pop r15", "pop r14", "pop r13", "pop r12", "pop rbx", "pop rbp",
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
pub unsafe fn switch(save: *mut u64, load: u64, stack_top: u64, space: Option<u64>) {
    // SAFETY: interrupts are off, per the caller.
    unsafe {
        gdt::set_kernel_stack(stack_top);
        entry::enter(space);
        // The kernel has no use for these and saves none of them, but a program can
        // write them, and the next one would read what it wrote.
        asm!("mov ds, {0:e}", "mov es, {0:e}", "mov fs, {0:e}", "mov gs, {0:e}", in(reg) 0);
        switch_stacks(save, load);
    }
}

/// A stack that looks as if switch() had been called at the start of `entry`.
///
/// # Safety
/// The 64 bytes below `top` are mapped, and nobody is using them.
pub unsafe fn prepare_stack(top: u64, entry: extern "C" fn() -> !) -> u64 {
    // Six registers, then the address for ret, then 8 bytes: a function expects to
    // find the stack aligned to 16, less the return address.
    let sp = top - 8 * 8;
    // SAFETY: per the caller; the top is aligned to 16.
    unsafe { (sp as *mut [u64; 8]).write([0, 0, 0, 0, 0, 0, entry as usize as u64, 0]) }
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
                "mov rbx, -1", "mov rbp, -1", "mov r12, -1", "mov r13, -1", "mov r14, -1",
                "mov r15, -1",
                "call switch_stacks",
                "ud2",
                in("rdi") NOWHERE.as_ptr(), in("rsi") HERE.load(Relaxed),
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
            "push rbx", "push rbp",
            "mov ebx, 1", "mov ebp, 2", "mov r12d, 3", "mov r13d, 4", "mov r14d, 5", "mov r15d, 6",
            "call switch_stacks",
            // One hexadecimal digit each: a swap shows.
            "mov rax, r15",
            "shl rax, 4", "add rax, r14", "shl rax, 4", "add rax, r13", "shl rax, 4", "add rax, r12",
            "shl rax, 4", "add rax, rbp", "shl rax, 4", "add rax, rbx",
            "pop rbp", "pop rbx",
            in("rdi") HERE.as_ptr(), in("rsi") load,
            out("rax") found,
            out("r12") _, out("r13") _, out("r14") _, out("r15") _,
            clobber_abi("C"),
        );
    }
    kcheck!(found == 0x654321);
}
