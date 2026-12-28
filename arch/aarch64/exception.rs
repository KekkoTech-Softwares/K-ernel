// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// exception.rs — what happens after vectors.s has saved the registers.

use core::arch::{asm, global_asm};
use core::mem::{offset_of, size_of};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::gic;
use crate::console::{self, Color, kprint};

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

const INSTRUCTION_ABORT: u64 = 0x21; // from this same level
const DATA_ABORT: u64 = 0x25;
const BRK: u64 = 0x3C;

/// Six bits: newer CPUs have more to say above them.
fn class(esr: u64) -> u64 {
    esr >> 26 & 0x3F
}

fn class_name(class: u64) -> &'static str {
    match class {
        0x00 => "undefined instruction",
        0x07 => "FP or SIMD instruction",
        0x0E => "illegal execution state",
        INSTRUCTION_ABORT => "instruction abort",
        0x22 => "misaligned pc",
        DATA_ABORT => "data abort",
        0x26 => "misaligned stack",
        BRK => "breakpoint",
        _ => "unexpected",
    }
}

/// Called by vectors.s and by nothing else.
#[unsafe(no_mangle)]
extern "C" fn exception_dispatch(frame: &mut Frame, kind: u64) {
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
    console::set_channels(console::DEVICES);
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
