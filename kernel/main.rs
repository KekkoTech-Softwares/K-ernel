// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// main.rs — root of the kernel, and the first Rust code that runs.
//
// boot.s calls kernel_main() in 64-bit mode, with paging on and interrupts off.
// There is nothing underneath: no libc, no allocator, no operating system.
//
// `unsafe` is confined to the edges (registers, ports, what the bootloader left
// behind); everything else is safe code, with overflow checks on in release too.

#![no_std]
#![no_main]

use core::cell::UnsafeCell;

#[cfg(target_arch = "x86_64")]
#[path = "../arch/x86_64/mod.rs"]
mod arch;
mod console;
mod ktest;
mod mm;
mod multiboot;
mod panic;
mod version;

use console::{Color, kinfo, kprint};
use mm::pmm;

/// What a Multiboot bootloader leaves in eax. Not the header magic (0x1BADB002)
/// it looks for inside the kernel.
const BOOTLOADER_MAGIC: u32 = 0x2BAD_B002;

/// 100 ticks a second, 10 ms each: fine enough for timeouts and scheduling,
/// coarse enough to cost nothing. A policy, so it is here and not in the driver.
const TIMER_HZ: u32 = 100;

#[unsafe(no_mangle)]
extern "C" fn kernel_main(magic: u32, mb_info: u64) -> ! {
    arch::init();
    // Started now, with interrupts still off: nothing is delivered until
    // irq_enable(), so no self test has to survive a tick in the middle of it.
    arch::timer_init(TIMER_HZ);

    // The magic is the gate on everything mb_info points to: without it that
    // address is just whatever was left in a register.
    assert!(magic == BOOTLOADER_MAGIC, "not booted through Multiboot: magic {magic:#010x}");
    // SAFETY: the magic is right.
    unsafe { mm::init(mb_info) };

    kinfo!("{} is starting...\n", version::NAME);
    kprint!("\n");
    console::colored(Color::LightCyan, format_args!("{} v{}\n", version::NAME, version::VERSION));
    kprint!("{}\n{}\n\n", version::COPYRIGHT, version::LICENSE);

    // The details go to the serial port only, the verdict everywhere.
    kinfo!("{} self-test is starting...\n", version::NAME);
    ktest::run();

    kprint!("\n\nBooted through GRUB/Multiboot.\n\n");
    kinfo!("memory: {} KiB free\n", pmm::free_frames() as u64 * pmm::FRAME_SIZE / 1024);

    arch::irq_enable();
    kinfo!("interrupts enabled, timer at {TIMER_HZ} Hz\n");

    // Seen beating once, or "the timer is installed" is a claim nobody checked:
    // a line left masked or a gate pointing elsewhere stops the boot here. The
    // rate needs a clock outside the machine, so it was measured by hand: 2504
    // ticks in 25.05 s.
    let start = arch::timer_ticks();
    while arch::timer_ticks() == start {
        arch::halt();
    }
    kinfo!("timer is ticking: {start} -> {}\n", arch::timer_ticks());

    loop {
        arch::halt();
    }
}

/// A global without a lock, for state with a single owner: written at boot, or
/// by code that cannot be interrupted by another user of it. Every access goes
/// through a raw pointer, so each one has to say why it is safe.
// ponytail: one CPU only. Each of these needs a second look when SMP arrives.
struct RacyCell<T>(UnsafeCell<T>);

// SAFETY: the promise is made at each use of get(), not here.
unsafe impl<T> Sync for RacyCell<T> {}

impl<T> RacyCell<T> {
    const fn new(value: T) -> Self {
        RacyCell(UnsafeCell::new(value))
    }

    const fn get(&self) -> *mut T {
        self.0.get()
    }
}
