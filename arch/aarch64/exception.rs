// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// exception.rs — what happens after vectors.s has saved the registers.

use core::arch::{asm, global_asm};
use core::mem::{offset_of, size_of};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::gic;
use crate::console::{self, Color, kprint};
use crate::syscall;
use crate::task::{self, Outcome};

global_asm!(include_str!("vectors.s"));

unsafe extern "C" {
    static vectors: u8;
}

/// What vectors.s leaves on the stack.
#[repr(C)]
pub struct Frame {
    x: [u64; 31],
    sp: u64,
    elr: u64,
    spsr: u64,
    esr: u64,
    far: u64,
}
const _: () = assert!(size_of::<Frame>() == 288 && offset_of!(Frame, elr) == 256);

pub fn vectors_address() -> u64 {
    (&raw const vectors) as u64
}

pub fn init() {
    // SAFETY: a complete table, aligned to 2 KiB, that never moves.
    unsafe { asm!("msr vbar_el1, {}", "isb", in(reg) vectors_address(), options(nostack)) }
}

/// The one brk the self tests fire. Any other is fatal.
pub static BREAKPOINT_EXPECTED: AtomicBool = AtomicBool::new(false);
pub static BREAKPOINT_FLAGS: AtomicU64 = AtomicU64::new(0);

/// A memory fault the self tests provoke on purpose. Non-zero means the next one
/// is expected, and execution goes on from there. One shot: taking it disarms it.
pub static PROBE_RESUME: AtomicU64 = AtomicU64::new(0);
pub static PROBE_ESR: AtomicU64 = AtomicU64::new(0);

const SYNC: u64 = 4;
const IRQ: u64 = 5;
/// Added by vectors.s to the vector when the stack had run out.
const OVERFLOW: u64 = 16;

/// Added when it was a program.
const USER: u64 = 8;

const INSTRUCTION_ABORT: u64 = 0x21; // from this same level
const DATA_ABORT: u64 = 0x25;
const BRK: u64 = 0x3C;
const SVC: u64 = 0x15;
const INSTRUCTION_ABORT_USER: u64 = 0x20;
const DATA_ABORT_USER: u64 = 0x24;

/// Six bits: newer CPUs have more to say above them.
fn class(esr: u64) -> u64 {
    esr >> 26 & 0x3F
}

fn class_name(class: u64) -> &'static str {
    match class {
        0x00 => "undefined instruction",
        0x07 => "FP or SIMD instruction",
        0x01 => "waiting instruction",
        0x18 => "privileged register",
        0x0E => "illegal execution state",
        INSTRUCTION_ABORT | INSTRUCTION_ABORT_USER => "instruction abort",
        0x22 => "misaligned pc",
        DATA_ABORT | DATA_ABORT_USER => "data abort",
        0x26 => "misaligned stack",
        BRK => "breakpoint",
        _ => "unexpected",
    }
}

/// Called by vectors.s and by nothing else.
#[unsafe(no_mangle)]
extern "C" fn exception_dispatch(frame: &mut Frame, kind: u64) {
    if kind & !3 == USER {
        from_user(frame, kind);
        return;
    }
    match (kind, class(frame.esr)) {
        (IRQ, _) => gic::dispatch(),
        (SYNC, BRK) if BREAKPOINT_EXPECTED.swap(false, Ordering::Relaxed) => {
            let daif: u64;
            // SAFETY: only reads the register.
            unsafe { asm!("mrs {}, daif", out(reg) daif, options(nomem, nostack)) }
            BREAKPOINT_FLAGS.store(daif, Ordering::Relaxed);
            frame.elr += 4; // brk leaves it on itself
        }
        (SYNC, INSTRUCTION_ABORT | DATA_ABORT) => {
            match PROBE_RESUME.swap(0, Ordering::Relaxed) {
                0 => fatal(frame, kind),
                resume => {
                    PROBE_ESR.store(frame.esr, Ordering::Relaxed);
                    frame.elr = resume;
                }
            }
        }
        _ => fatal(frame, kind),
    }
}

/// Something happened while a program was running, or it asked for something.
fn from_user(frame: &mut Frame, kind: u64) {
    // The program's stack pointer is a register of its own, and by the time we go
    // back another program may have used it.
    // SAFETY: only reads the register: the kernel does not use it.
    unsafe { asm!("mrs {}, sp_el0", out(reg) frame.sp, options(nomem, nostack)) }
    match (kind - USER, class(frame.esr)) {
        (1, _) => gic::dispatch(),
        (0, SVC) => {
            super::irq_enable();
            (frame.x[0], frame.x[1]) = syscall::dispatch(frame.x[8], frame.x[0], frame.x[1]);
            super::irq_disable();
        }
        // The cause is not removed, so there is no going back to it: the program
        // ends here.
        (0, class) => task::end_program(Outcome::Fault {
            what: class_name(class),
            at: frame.elr,
            address: matches!(class, INSTRUCTION_ABORT_USER | DATA_ABORT_USER)
                .then_some(frame.far),
        }),
        // About the machine, whoever was running.
        _ => fatal(frame, kind),
    }
    task::leave_kernel();
    // The arithmetic flags are the program's own; the rest says where eret goes.
    frame.spsr &= 0xF000_0000;
    // SAFETY: interrupts are off until eret. The other register is one that programs
    // can write: nobody finds there what another one left.
    unsafe {
        asm!("msr sp_el0, {}", "msr tpidr_el0, xzr", in(reg) frame.sp, options(nomem, nostack));
    }
}

/// Starts a program, with nothing of the kernel's in the registers.
///
/// # Safety
/// The current task is a program, its memory is in use, and nothing on this stack is
/// needed any more.
pub unsafe fn enter_user(entry: u64, stack: u64, argument: u64) -> ! {
    super::irq_disable();
    // SAFETY: eret to EL0, interrupts on. From here the kernel's stack is empty, for
    // the exceptions to come: 32 KiB, at a multiple of 64.
    unsafe {
        asm!(
            "msr elr_el1, x1",
            "msr sp_el0, x2",
            "msr spsr_el1, xzr",
            "msr tpidr_el0, xzr",
            "mov x1, sp",
            "and x1, x1, #0xFFFFFFFFFFFF0000",
            "add sp, x1, #0x8000",
            "mov x1, xzr", "mov x2, xzr", "mov x3, xzr", "mov x4, xzr", "mov x5, xzr",
            "mov x6, xzr", "mov x7, xzr", "mov x8, xzr", "mov x9, xzr", "mov x10, xzr",
            "mov x11, xzr", "mov x12, xzr", "mov x13, xzr", "mov x14, xzr", "mov x15, xzr",
            "mov x16, xzr", "mov x17, xzr", "mov x18, xzr", "mov x19, xzr", "mov x20, xzr",
            "mov x21, xzr", "mov x22, xzr", "mov x23, xzr", "mov x24, xzr", "mov x25, xzr",
            "mov x26, xzr", "mov x27, xzr", "mov x28, xzr", "mov x29, xzr", "mov x30, xzr",
            "eret",
            in("x0") argument,
            in("x1") entry,
            in("x2") stack,
            options(noreturn),
        )
    }
}

/// Prints everything the CPU knew, then stops.
fn fatal(f: &Frame, kind: u64) -> ! {
    static REPORTING: AtomicBool = AtomicBool::new(false);
    if REPORTING.swap(true, Ordering::Relaxed) {
        panic!("exception while reporting another one, at {:#x}", f.elr);
    }
    let source = match kind & 3 {
        0 => class_name(class(f.esr)),
        2 => "FIQ",
        3 => "SError, an asynchronous hardware error",
        _ => "IRQ",
    };

    // Whatever the output was set to: the self tests use the serial port alone.
    console::last_words();
    console::set_color(Color::LightRed);
    kprint!("\n--- EXCEPTION, vector {}: {source} ---\n", kind & 15);
    for (i, x) in f.x.iter().enumerate() {
        kprint!("x{i:<2}={x:016x}{}", if i % 3 == 2 { '\n' } else { ' ' });
    }
    kprint!("sp ={:016x} pc ={:016x}\n", f.sp, f.elr);
    kprint!("far={:016x} esr={:08x} spsr={:08x}\n", f.far, f.esr, f.spsr);
    if kind & OVERFLOW != 0 {
        panic!("kernel stack overflow at {:#x}", f.elr);
    }
    panic!("unhandled exception ({source}) at {:#x}", f.elr);
}
