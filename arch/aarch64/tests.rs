// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// tests.rs — boot self tests of the machine layer. They ask the hardware what
// it holds, not the kernel what it meant to write.

use core::arch::asm;
use core::sync::atomic::Ordering::Relaxed;

use super::{exception, gic as controller, timer as clock};
use crate::ktest::kcheck;
use crate::mm::paging;

macro_rules! read_register {
    ($name:literal) => {{
        let value: u64;
        // SAFETY: only reads the register.
        unsafe { asm!(concat!("mrs {}, ", $name), out(reg) value, options(nomem, nostack)) }
        value
    }};
}

pub fn cpu() {
    kcheck!(read_register!("CurrentEL") == 1 << 2);
    let sctlr = read_register!("sctlr_el1");
    kcheck!(sctlr & 0x1005 == 0x1005); // MMU, both caches
    kcheck!(sctlr & 1 << 19 != 0); // WXN: writable is never executable
    // The debug channel is closed to programs. Asked here and not by one of them,
    // because old versions of QEMU let it through all the same.
    kcheck!(read_register!("mdscr_el1") & 1 << 12 != 0 && read_register!("tpidrro_el0") == 0);
    // The lower half belongs to programs, and none is running: nothing is there.
    let programs = read_register!("ttbr0_el1") & 0xFFFF_FFFF_F000;
    kcheck!([0, 0x40_0000, 0x7FFF_FFFF_F000].iter().all(|&at| paging::lookup(programs, at).is_none()));
    kcheck!(read_register!("mair_el1") & 0xFFFF == 0x04FF);
    kcheck!(read_register!("ttbr1_el1") >> 48 == 1); // away from the ASID of boot.s
    kcheck!(read_register!("cpacr_el1") >> 20 & 3 == 0); // FP traps
}

pub fn vectors() {
    let vbar = read_register!("vbar_el1");
    kcheck!(vbar == exception::vectors_address() && vbar.is_multiple_of(2048));

    // The whole path, there and back, with a value in every register that must
    // come out as it went in. x29 is not among them: the compiler wants it.
    exception::BREAKPOINT_EXPECTED.store(true, Relaxed);
    exception::BREAKPOINT_FLAGS.store(0, Relaxed);
    let mut x = [0u64; 30];
    let (before, after): (u64, u64);
    // SAFETY: the breakpoint is expected, and execution resumes after it. Every
    // register is saved around it; the 256 bytes of stack are given back.
    unsafe {
        asm!(
            "stp x19, x29, [sp, #-32]!",
            "stp x18, x0, [sp, #16]",
            "mov x30, sp",
            "str x30, [sp, #-16]!",
            ".irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28",
            "mov x\\n, #(\\n + 100)",
            ".endr",
            "mov x30, #130",
            "brk #0",
            "sub sp, sp, #256",
            "stp x0, x1, [sp]",
            "stp x2, x3, [sp, #16]",
            "stp x4, x5, [sp, #32]",
            "stp x6, x7, [sp, #48]",
            "stp x8, x9, [sp, #64]",
            "stp x10, x11, [sp, #80]",
            "stp x12, x13, [sp, #96]",
            "stp x14, x15, [sp, #112]",
            "stp x16, x17, [sp, #128]",
            "stp x18, x19, [sp, #144]",
            "stp x20, x21, [sp, #160]",
            "stp x22, x23, [sp, #176]",
            "stp x24, x25, [sp, #192]",
            "stp x26, x27, [sp, #208]",
            "stp x28, x30, [sp, #224]",
            "ldr x0, [sp, #296]", // the array: 256 + 16 + 24
            "mov x1, #0",
            "2: ldr x2, [sp, x1, lsl #3]",
            "str x2, [x0, x1, lsl #3]",
            "add x1, x1, #1",
            "cmp x1, #30",
            "b.ne 2b",
            "add sp, sp, #256",
            "ldr x20, [sp], #16",
            "mov x21, sp",
            "ldr x18, [sp, #16]",
            "ldp x19, x29, [sp], #32",
            inout("x0") x.as_mut_ptr() => _,
            out("x20") before, out("x21") after,
            out("x1") _, out("x2") _, out("x3") _, out("x4") _, out("x5") _, out("x6") _,
            out("x7") _, out("x8") _, out("x9") _, out("x10") _, out("x11") _, out("x12") _,
            out("x13") _, out("x14") _, out("x15") _, out("x16") _, out("x17") _,
            out("x22") _, out("x23") _, out("x24") _, out("x25") _, out("x26") _,
            out("x27") _, out("x28") _, out("x30") _,
        );
    }
    kcheck!(!exception::BREAKPOINT_EXPECTED.load(Relaxed));
    kcheck!(x[..29].iter().zip(100..).all(|(&x, n)| x == n) && x[29] == 130);
    kcheck!(before == after);
    // Inside, everything was off: D, A, I and F.
    kcheck!(exception::BREAKPOINT_FLAGS.load(Relaxed) == 0x3C0);
}

pub fn gic() {
    // SAFETY: two registers of the redistributor, without side effects.
    let read = |index| unsafe { controller::redistributor(index).read_volatile() };
    // One line open, the timer, and all of them delivered as IRQ.
    kcheck!(read(controller::GICR_ISENABLER0) == 1 << 27);
    kcheck!(read(controller::GICR_IGROUPR0) == 0xFFFF_FFFF);
    kcheck!(read_register!("S3_0_C12_C12_5") & 1 == 1); // ICC_SRE_EL1
    kcheck!(read_register!("S3_0_C12_C12_7") & 1 == 1); // ICC_IGRPEN1_EL1
    kcheck!(read_register!("S3_0_C4_C6_0") > 0xA0); // the mask lets the timer in
}

pub fn timer() {
    kcheck!(read_register!("daif") & 1 << 7 != 0); // still off
    kcheck!(clock::ticks() == 0);
    kcheck!(read_register!("cntv_ctl_el0") & 0b11 == 0b01); // on, not masked
    // The first deadline is one tick away from when it was set: 100 Hz.
    let (now, deadline) = (read_register!("cntvct_el0"), read_register!("cntv_cval_el0"));
    kcheck!(deadline < now + clock::frequency() / 100 + 1);
    kcheck!(clock::frequency() >= 1_000_000);
}
