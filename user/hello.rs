// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// hello.rs — the first program of all.

#![no_std]
#![no_main]

mod system;

use system::{clock, end, key, nap};

#[unsafe(no_mangle)]
extern "C" fn _start(_: u64) -> ! {
    say!("Hello from outside the kernel.");
    let start = clock();
    nap(500);
    say!("I asked for a nap of 500 ms, and it took {}.", clock() - start);
    say!("Press a key.");
    say!("That was {:?}. Goodbye.", key());
    end(0)
}
