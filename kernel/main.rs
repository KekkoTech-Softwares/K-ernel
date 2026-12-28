// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// main.rs — root of the kernel, and the first Rust code that runs.
//
// boot.s calls kernel_main() in the upper half of a 64-bit address space, with
// paging on and interrupts off.
// There is nothing underneath: no libc, no allocator, no operating system.
//
// `unsafe` is confined to the edges (registers, ports, what the bootloader left
// behind); everything else is safe code, with overflow checks on in release too.

#![no_std]
#![no_main]

extern crate alloc;

use core::cell::UnsafeCell;

#[cfg(target_arch = "x86_64")]
#[path = "../arch/x86_64/mod.rs"]
mod arch;
#[cfg(target_arch = "aarch64")]
#[path = "../arch/aarch64/mod.rs"]
mod arch;
mod console;
// One of the two boot formats is only here for its tests, on each machine.
#[cfg_attr(target_arch = "x86_64", allow(dead_code))]
mod fdt;
mod fdt_test;
mod input;
mod ktest;
mod lock;
mod mm;
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
mod multiboot;
mod panic;
mod task;
mod task_test;
mod version;

use console::{Color, kinfo, kprint};
use mm::pmm;

/// 100 ticks a second, 10 ms each: fine enough for timeouts and scheduling,
/// coarse enough to cost nothing. A policy, so it is here and not in the driver.
const TIMER_HZ: u32 = 100;

#[unsafe(no_mangle)]
extern "C" fn kernel_main(boot0: u64, boot1: u64) -> ! {
    // SAFETY: what boot.s passed on.
    let (map, map_bytes) = unsafe { arch::init(boot0, boot1) };
    // Started now, with interrupts still off: nothing is delivered until
    // irq_enable(), so no self test has to survive a tick in the middle of it.
    arch::timer_init(TIMER_HZ);
    // SAFETY: the map the bootloader left, for a kernel that is alone.
    unsafe { mm::init(map, map_bytes) };

    kinfo!("{} is starting...\n", version::NAME);
    kprint!("\n");
    console::colored(Color::LightCyan, format_args!("{} v{}\n", version::NAME, version::VERSION));
    kprint!("{}\n{}\n\n", version::COPYRIGHT, version::LICENSE);

    // The details go to the serial port only, the verdict everywhere.
    kinfo!("{} self-test is starting...\n", version::NAME);
    ktest::run();
    kinfo!("Rule 3: don't believe what you're told. Double-checked.\n");
    task::init();

    kprint!("\n");
    kinfo!("memory: {} KiB free\n", pmm::free_frames() as u64 * pmm::FRAME_SIZE / 1024);

    arch::input_init();
    arch::irq_enable();
    kinfo!("interrupts enabled, timer at {TIMER_HZ} Hz: wheels up in 30\n");

    // Seen beating once, or "the timer is installed" is a claim nobody checked:
    // a line left masked or a gate pointing elsewhere stops the boot here. The
    // rate needs a clock outside the machine, so it was measured by hand: 2504
    // ticks in 25.05 s.
    let start = arch::timer_ticks();
    while arch::timer_ticks() == start {
        arch::halt();
    }
    kinfo!("timer is ticking: {start} -> {}\n", arch::timer_ticks());
    ktest::run_live();
    kinfo!("several tasks at once, a turn each every tick\n");
    kinfo!("7-Adam-15, show this kernel on duty\n");

    kinfo!("the keyboard works, the shell does not exist yet: type away\n\n");
    let mut line = input::Line::new();
    loop {
        while let Some(byte) = input::read() {
            line.echo(byte);
        }
        // ponytail: looks again at every tick, 10 ms. A task that sleeps until there
        // is something to read, when more than one needs it.
        task::sleep(1);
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
