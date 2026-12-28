// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// probe.rs — touching an address to see what happens, for the self tests.

use core::arch::asm;
use core::sync::atomic::Ordering::Relaxed;

use super::idt;
use crate::mm::paging::Fault;

/// A function that only returns, in machine code.
pub const RET: [u8; 4] = [0xC3, 0, 0, 0];

macro_rules! probe {
    ($insn:literal, $addr:expr) => {{
        // Armed for one fault, ours: nobody else may run until it is over.
        let irq = super::irq_save();
        // SAFETY: if it faults, isr_dispatch() resumes at 3; if it does not, a
        // write puts back the byte it read and a call lands on a ret.
        unsafe {
            asm!(
                "lea {tmp}, [rip + 3f]",
                "mov [{resume}], {tmp}",
                "mov {sp}, rsp",
                $insn,
                "3:",
                "mov rsp, {sp}", // a call that faults has already pushed
                tmp = out(reg) _,
                sp = out(reg) _,
                resume = in(reg) idt::PROBE_RESUME.as_ptr(),
                addr = in(reg) $addr,
                out("al") _,
            );
        }
        // Still armed: nothing happened. Bit 0: the page is there.
        let armed = idt::PROBE_RESUME.swap(0, Relaxed) != 0;
        let fault = (!armed).then(|| match idt::PROBE_ERROR.load(Relaxed) & 1 {
            0 => Fault::Missing,
            _ => Fault::Denied,
        });
        super::irq_restore(irq);
        fault
    }};
}

pub fn read(addr: u64) -> Option<Fault> {
    probe!("mov al, [{addr}]", addr)
}

pub fn write(addr: u64) -> Option<Fault> {
    probe!("mov al, [{addr}]\nmov [{addr}], al", addr)
}

/// There must be a RET at `addr`.
pub fn execute(addr: u64) -> Option<Fault> {
    probe!("call {addr}", addr)
}
