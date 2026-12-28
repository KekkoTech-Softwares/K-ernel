// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// probe.rs — touching an address to see what happens, for the self tests.

use core::arch::asm;
use core::sync::atomic::Ordering::Relaxed;

use super::exception;
use crate::mm::paging::Fault;

/// A function that only returns, in machine code.
pub const RET: [u8; 4] = 0xD65F_03C0u32.to_le_bytes();

macro_rules! probe {
    ($insn:literal, $addr:expr) => {{
        // Armed for one fault, ours: nobody else may run until it is over.
        let irq = super::irq_save();
        // SAFETY: if it faults, exception_dispatch() resumes at 3; if it does
        // not, a write puts back the byte it read and a call lands on a ret.
        unsafe {
            asm!(
                "adr {tmp}, 3f",
                "str {tmp}, [{resume}]",
                $insn,
                "3:",
                tmp = out(reg) _,
                resume = in(reg) exception::PROBE_RESUME.as_ptr(),
                addr = in(reg) $addr,
                out("x30") _,
            );
        }
        // Still armed: nothing happened. Fault status 0b0011xx: permission.
        let armed = exception::PROBE_RESUME.swap(0, Relaxed) != 0;
        let fault = (!armed).then(|| match exception::PROBE_ESR.load(Relaxed) >> 2 & 0xF {
            1 => Fault::Missing,
            3 => Fault::Denied,
            other => panic!("probe: fault status {other:#x}"),
        });
        super::irq_restore(irq);
        fault
    }};
}

pub fn read(addr: u64) -> Option<Fault> {
    probe!("ldrb {tmp:w}, [{addr}]", addr)
}

pub fn write(addr: u64) -> Option<Fault> {
    probe!("ldrb {tmp:w}, [{addr}]\nstrb {tmp:w}, [{addr}]", addr)
}

/// There must be a RET at `addr`.
pub fn execute(addr: u64) -> Option<Fault> {
    probe!("blr {addr}", addr)
}
