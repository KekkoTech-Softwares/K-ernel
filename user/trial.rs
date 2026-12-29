// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// trial.rs — a program that misbehaves in every way we could think of, one at a
// time: which one is in the argument. kernel/user_test.rs knows how each must end.

#![no_std]
#![no_main]

mod system;

use core::arch::asm;
use core::hint::black_box;
use system::{call, clock, end, key, nap};

fn read(at: u64) -> ! {
    // SAFETY: none. That is the point, here and in the rest of the file.
    unsafe { black_box((at as *const u8).read_volatile()) };
    end(0)
}

fn write(at: u64) -> ! {
    // SAFETY: see above.
    unsafe { (at as *mut u8).write_volatile(1) };
    end(0)
}

fn jump(at: u64) -> ! {
    // SAFETY: see above.
    unsafe { core::mem::transmute::<u64, extern "C" fn()>(at)() };
    end(0)
}

fn dive(depth: u64) -> u64 {
    let here = black_box([depth; 64]);
    if depth == u64::MAX { 0 } else { dive(depth + 1) + here[(depth % 64) as usize] }
}

/// Arithmetic that keeps all the registers busy for a while.
fn churn(seed: u64) -> u64 {
    let mut x = [seed, 2, 3, 4, 5, 6, 7, 8];
    for i in 0..300_000 {
        for j in 0..8 {
            x[j] = x[j].rotate_left(5).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ x[(j + 1) % 8] ^ i;
        }
    }
    x.iter().fold(0, |a, b| a ^ b)
}

macro_rules! machine {
    ($x86:literal, $arm:literal) => {{
        // SAFETY: see above.
        #[cfg(target_arch = "x86_64")]
        unsafe { asm!($x86, out("rax") _, out("rdx") _) }
        // SAFETY: see above.
        #[cfg(target_arch = "aarch64")]
        unsafe { asm!($arm, out("x0") _) }
        end(0)
    }};
}

static mut ZERO: [u8; 5000] = [0; 5000];
static mut DATA: [u8; 4] = [0xC3, 0, 0, 0];
static TEXT: &str = "hello";

#[unsafe(no_mangle)]
extern "C" fn _start(which: u64) -> ! {
    const KERNEL: u64 = 0xFFFF_FFFF_8000_0000;
    const MEMORY: u64 = 0xFFFF_8000_0000_0000;
    const STACKS: u64 = 0xFFFF_C000_0001_0000;
    let own_code = _start as *const () as u64;
    match which {
        0 => {
            // SAFETY: nobody else has it.
            let zero = unsafe { (*&raw const ZERO).iter().all(|&b| b == 0) };
            end(if zero { 7 } else { 1 })
        }
        1 => read(KERNEL),
        2 => write(MEMORY + 0x10_0000),
        3 => read(STACKS),
        4 => jump(KERNEL),
        5 => read(0),
        6 => write(own_code),
        7 => write(TEXT.as_ptr() as u64),
        8 => jump(&raw const DATA as u64),
        9 => end(dive(0)),
        10 => machine!("hlt", "msr daifset, #2"),
        11 => machine!("in al, 0x60", "mrs x0, sctlr_el1"),
        12 => machine!("mov rax, cr3", "mrs x0, ttbr1_el1"),
        13 => machine!("int 14", "hvc #0"),
        14 => machine!("xorps xmm0, xmm0", ".inst 0x9E6703E0"),
        15 => machine!("syscall", "brk #1"),
        // Flags that must neither hurt the kernel nor stay: nested task, alignment
        // check, and I/O privilege.
        16 => {
            #[cfg(target_arch = "x86_64")]
            // SAFETY: see above.
            let flags = unsafe {
                let flags: u64;
                asm!("push 0x47202", "popfq", "mov rax, 4", "int 48", "pushfq", "pop {}",
                    out(reg) flags, out("rax") _, out("rdx") _);
                flags
            };
            #[cfg(target_arch = "aarch64")]
            let flags = 0;
            end(flags & 0x4_7000)
        }
        // Pointers the kernel must refuse, all with one that it must not.
        17 => {
            let own = TEXT.as_ptr() as u64;
            let bad = [
                (KERNEL, 1), (MEMORY, 1), (0, 1), (own, u64::MAX), (u64::MAX, 2), (own, 1 << 40),
                (1 << 47, 1), (own | 1 << 56, 1), (own, 4097),
            ];
            let refused = bad.iter().filter(|(at, len)| call(1, *at, *len).0 != 0).count();
            end((refused != bad.len() || call(1, own, 0).0 != 0) as u64)
        }
        18 => end((call(0, 0, 0).0 == 0 || call(99, 1, 2).0 == 0 || call(u64::MAX, 0, 0).0 == 0) as u64),
        19 => {
            let first = churn(black_box(which));
            end((0..20).any(|_| churn(black_box(which)) != first) as u64)
        }
        20 => {
            let start = clock();
            nap(50);
            let slept = clock() - start;
            end(!(50..200).contains(&slept) as u64)
        }
        21 => loop {
            core::hint::spin_loop();
        },
        22 => {
            key();
            end(0)
        }
        23 => {
            nap(u64::MAX);
            end(0)
        }
        24 => machine!("movd mm0, eax", "mrs x0, tcr_el1"),
        25 => machine!("fld1", "mrs x0, cntvct_el0"),
        // Something in the registers that no switch saves, and who looks for it.
        26 => {
            #[cfg(target_arch = "x86_64")]
            // SAFETY: see above.
            unsafe {
                asm!("mov ds, {0:e}", "mov es, {0:e}", "mov fs, {0:e}", "mov gs, {0:e}", in(reg) 0x1B)
            }
            loop {
                core::hint::spin_loop();
            }
        }
        27 => {
            let found: u64 = 0;
            #[cfg(target_arch = "x86_64")]
            // SAFETY: see above.
            let found = unsafe {
                let (a, b, c, d): (u64, u64, u64, u64);
                asm!("mov {0:r}, ds", "mov {1:r}, es", "mov {2:r}, fs", "mov {3:r}, gs",
                    out(reg) a, out(reg) b, out(reg) c, out(reg) d);
                found | a | b | c | d
            };
            end(found)
        }
        _ => panic!("no such trial"),
    }
}
