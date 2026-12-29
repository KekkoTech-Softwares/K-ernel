// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// panic.rs — the last words of a kernel that cannot go on.
//
// In user space a fatal error kills one process. Here there is nothing
// underneath: once an invariant is broken, going on means corrupting whatever
// still works. So the kernel says why, as loudly as it can, and stops.

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::arch;
use crate::console::{self, Color, kprint};

const EPITAPHS: [&str; 6] = [
    "WASTED",
    "Rule 39: there is no such thing as a coincidence.",
    "The unsub is in the registers above.",
    "7-Adam-15, requesting backup.",
    "This one goes to the Commissioner.",
    "We had a plan.",
];

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    /// A panic while printing a panic: the second one stays silent, or the two
    /// would call each other until the stack ends.
    static PANICKING: AtomicBool = AtomicBool::new(false);

    // First of all: nothing that arrives from now on is worth serving.
    arch::irq_disable();

    if !PANICKING.swap(true, Ordering::Relaxed) {
        console::last_words();
        console::set_color(Color::LightRed);
        kprint!("\nKERNEL PANIC: {}", info.message());
        if let Some(l) = info.location() {
            kprint!(" [{}:{}]", l.file(), l.line());
        }
        kprint!("\n\nTell us about it: {}", crate::version::HOME);
        // After everything useful has been said. The line of the source picks
        // one, so the same error always gets the same.
        let line = info.location().map_or(0, |l| l.line() as usize);
        kprint!("\n\n{}\n", EPITAPHS[line % EPITAPHS.len()]);
    }

    // A loop, because an NMI wakes the CPU up even with interrupts off.
    loop {
        arch::halt();
    }
}
