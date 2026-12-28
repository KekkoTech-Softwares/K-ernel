// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// timer.rs — the generic timer of the CPU: the heartbeat of the kernel.
//
// The virtual one, because it works the same on bare metal and under a
// hypervisor.

use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::gic;

/// The interrupt every ARM server and QEMU wire it to.
// ponytail: fixed by the server architecture (SBSA). Read it from the device
// tree for the board that does otherwise.
pub const LINE: u32 = 27;
pub const MIN_HZ: u32 = 1;
pub const MAX_HZ: u32 = 1000;

static TICKS: AtomicU64 = AtomicU64::new(0);
/// Counter cycles between two ticks.
static INTERVAL: AtomicU64 = AtomicU64::new(0);

/// How fast the counter runs, in Hz, as written by the firmware.
pub fn frequency() -> u64 {
    let f: u64;
    // SAFETY: only reads the register.
    unsafe { asm!("mrs {}, cntfrq_el0", out(reg) f, options(nomem, nostack)) }
    f
}

/// Runs with interrupts off: short, and it never prints.
pub fn tick() {
    TICKS.fetch_add(1, Ordering::Relaxed);
    let interval = INTERVAL.load(Ordering::Relaxed);
    // From the deadline and not from now, or the time spent getting here would
    // add up. Moving it forward is also what lowers the interrupt line.
    // SAFETY: the timer is ours.
    unsafe {
        asm!(
            "mrs {t}, cntv_cval_el0", "add {t}, {t}, {i}", "msr cntv_cval_el0, {t}", "isb",
            t = out(reg) _, i = in(reg) interval, options(nostack),
        );
    }
}

/// Starts ticking, once, at boot. The rate asked for, or a hair faster: a
/// timeout can expire a little early but never late.
pub fn init(hz: u32) {
    static ARMED: AtomicBool = AtomicBool::new(false);
    assert!(
        !ARMED.swap(true, Ordering::Relaxed),
        "timer: already running, {hz} Hz asked for a second time"
    );
    assert!(
        (MIN_HZ..=MAX_HZ).contains(&hz),
        "timer: {hz} Hz is outside [{MIN_HZ}, {MAX_HZ}]"
    );
    let interval = frequency() / hz as u64;
    assert!(interval > 0, "timer: the firmware left no counter frequency");
    INTERVAL.store(interval, Ordering::Relaxed);
    // SAFETY: a deadline first, then on, with its interrupt not masked.
    unsafe {
        asm!(
            "isb", "mrs {t}, cntvct_el0", "add {t}, {t}, {i}", "msr cntv_cval_el0, {t}",
            "msr cntv_ctl_el0, {on}", "isb",
            t = out(reg) _, i = in(reg) interval, on = in(reg) 1u64, options(nostack),
        );
    }
    gic::enable(LINE);
}

/// Ticks since init().
pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

/// Waits with the CPU busy, for when there are no interrupts yet.
pub fn wait_ms(ms: u32) {
    let now = || {
        let now: u64;
        // SAFETY: only reads the counter.
        unsafe { asm!("isb", "mrs {}, cntvct_el0", out(reg) now, options(nostack)) }
        now
    };
    let start = now();
    while now().wrapping_sub(start) < frequency() / 1000 * ms as u64 {}
}
