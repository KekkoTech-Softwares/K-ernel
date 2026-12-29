// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// task_test.rs — self tests for the scheduler. Unlike the others they need the
// timer, so they run once interrupts are on.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::hint::{black_box, spin_loop};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};

use crate::arch::{self, probe};
use crate::console::kprint;
use crate::ktest::kcheck;
use crate::mm::paging::{Fault, phys_to_virt};
use crate::mm::pmm;
use crate::program::TRIAL;
use crate::task::{self, Outcome};

/// Waits, but not forever: a scheduler that does not work must be reported.
fn wait_for(done: impl Fn() -> bool) -> bool {
    let end = arch::timer_ticks() + 500;
    while !done() && arch::timer_ticks() < end {
        task::sleep(1);
    }
    done()
}

/// Two tasks that never give up the CPU, each waiting for the other.
fn test_preemption() {
    static TURNS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    static STOP: AtomicBool = AtomicBool::new(false);
    static DONE: AtomicU32 = AtomicU32::new(0);
    for i in 0..2 {
        let started = task::spawn("test", move || {
            while !STOP.load(Relaxed) {
                TURNS[i].fetch_add(1, Relaxed);
                spin_loop();
            }
            DONE.fetch_add(1, Relaxed);
        });
        kcheck!(started.is_ok());
    }
    task::sleep(40);
    STOP.store(true, Relaxed);
    kcheck!(wait_for(|| DONE.load(Relaxed) == 2));
    let [a, b] = [TURNS[0].load(Relaxed), TURNS[1].load(Relaxed)];
    // Neither is left behind.
    kcheck!(a > (a + b) / 4 && b > (a + b) / 4);
    kprint!(" {}%/{}% ", a * 100 / (a + b).max(1), b * 100 / (a + b).max(1));
}

/// Nothing a task has in its registers or on its stack changes while it is away.
fn test_isolation() {
    fn work(seed: u64) -> u64 {
        let mut x = [seed, seed ^ 0xABCD, !seed, seed << 7, seed + 5, seed * 3, 99, seed | 1];
        for i in 0..40_000u64 {
            for j in 0..8 {
                x[j] = x[j].rotate_left(5).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ x[(j + 1) % 8] ^ i;
            }
        }
        x.iter().fold(0, |a, b| a ^ b)
    }
    let expected: Vec<u64> = (0..4).map(work).collect();
    let results = Arc::new([const { AtomicU64::new(0) }; 4]);
    let done = Arc::new(AtomicU32::new(0));
    for seed in 0..4u64 {
        let (results, done) = (results.clone(), done.clone());
        let started = task::spawn("test", move || {
            let mut all = true;
            let first = work(seed);
            for _ in 0..20 {
                all &= work(black_box(seed)) == first;
                // The heap as well, from many sides.
                all &= black_box(alloc::vec![seed; 100]).iter().all(|&s| s == seed);
            }
            results[seed as usize].store(if all { first } else { 0 }, Relaxed);
            done.fetch_add(1, Relaxed);
        });
        kcheck!(started.is_ok());
    }
    kcheck!(wait_for(|| done.load(Relaxed) == 4));
    kcheck!(results.iter().zip(&expected).all(|(r, e)| r.load(Relaxed) == *e));
}

fn test_sleep() {
    let start = arch::timer_ticks();
    task::sleep(5);
    let slept = arch::timer_ticks() - start;
    kcheck!((5..=10).contains(&slept));
}

/// Tasks that end give back what they had.
fn test_end() {
    static ENDED: AtomicU32 = AtomicU32::new(0);
    let owned = Arc::new(());
    let mut all_started = true;
    for round in 1..=20 {
        for _ in 0..8 {
            let owned = owned.clone();
            let started = task::spawn("test", move || {
                let _owned = owned;
                ENDED.fetch_add(1, Relaxed);
            });
            all_started &= started.is_ok();
        }
        if !wait_for(|| ENDED.load(Relaxed) == round * 8) {
            break;
        }
    }
    kcheck!(all_started && ENDED.load(Relaxed) == 160);
    kcheck!(wait_for(|| Arc::strong_count(&owned) == 1));
    let (made, free) = task::stacks();
    kcheck!(made <= 12); // 160 tasks, and never more than 8 at once
    kcheck!(wait_for(|| task::stacks().1 as u64 == made - 1)); // all but the idle one's
    kcheck!(free > 0);
}

/// A stack, seen from the task that runs on it.
fn test_stack() {
    static RESULT: AtomicU32 = AtomicU32::new(0);
    let started = task::spawn("test", || {
        let here = 0u8;
        let bottom = (&raw const here) as u64 & !0x7FFF;
        let top = bottom + 0x8000;
        let missing = Some(Fault::Missing);
        let ok = bottom >= 0xFFFF_C000_0000_0000
            && probe::write(bottom).is_none()
            && probe::write(top - 1).is_none()
            && probe::read(bottom - 1) == missing
            && probe::read(top) == missing
            && (bottom + 1..=top).contains(&arch::kernel_stack())
            && task::list().iter().any(|t| t.1 == "test" && t.2 == "running")
            && task::is_stack_guard(bottom - 1)
            && !task::is_stack_guard(bottom);
        RESULT.store(1 + ok as u32, Relaxed);
    });
    kcheck!(started.is_ok());
    kcheck!(wait_for(|| RESULT.load(Relaxed) != 0));
    kcheck!(RESULT.load(Relaxed) == 2);
    // And back on the one this code has had since boot.
    let top = arch::boot_stack_top();
    kcheck!((top - 0x4000..=top).contains(&arch::kernel_stack()));
}

/// With no memory left a task is refused, and the kernel goes on.
fn test_no_memory() {
    static GO: AtomicBool = AtomicBool::new(false);
    static ENDED: AtomicU64 = AtomicU64::new(0);
    let spawn = || {
        let load = black_box([7u8; 2000]); // two of these fill a frame of the heap
        task::spawn("test", move || {
            black_box(&load);
            while !GO.load(Relaxed) {
                task::sleep(1);
            }
            ENDED.fetch_add(1, Relaxed);
        })
    };
    let program = || task::start_program("trial", TRIAL, 0);

    // A few frames to give back one by one, then all the others: each piece holds
    // where the one before is, and how long.
    // ponytail: pieces of 256 MiB at most. Larger ones when there is a machine with
    // hundreds of GiB, where this would take seconds.
    let take = || -> [Option<u64>; 64] { core::array::from_fn(|_| pmm::alloc_contig(1, 1)) };
    // The first ones at 4 GiB, if there is RAM there: a program made of them finds out
    // who keeps half of an address.
    let first = pmm::alloc_contig(64, 1 << 20).or_else(|| pmm::alloc_contig(64, 1));
    let few: [_; 64] = core::array::from_fn(|i| first.map(|at| at + i as u64 * 4096));
    let mut blocks: Vec<Vec<u8>> = Vec::with_capacity(256);
    let mut last = (0, 0);
    for count in (0..=16).rev().map(|order| 1usize << order) {
        while let Some(at) = pmm::alloc_contig(count, 1) {
            let piece = phys_to_virt(at, 4096).expect("test: RAM out of reach");
            // SAFETY: ours, page aligned, and longer than this.
            unsafe { piece.cast::<(u64, usize)>().write(last) };
            last = (at, count);
        }
    }
    kcheck!(pmm::free_frames() == 0);
    // What the heap has left of that size, or it would hide a frame that is missing.
    loop {
        let mut block = Vec::new();
        if block.try_reserve_exact(2000).is_err() || blocks.try_reserve(1).is_err() {
            break;
        }
        blocks.push(block);
    }
    kcheck!(spawn().is_err());

    // Wherever it is that the memory ends, what was taken comes back.
    let mut clean = true;
    let mut refused = 0;
    let mut started = None;
    for (i, frame) in few.into_iter().flatten().enumerate() {
        pmm::free_contig(frame, 1);
        if started.is_none() {
            match program() {
                Ok(p) => started = Some(p),
                Err(why) => {
                    refused += 1;
                    clean &= why == "no memory left" && pmm::free_frames() == i + 1;
                }
            }
        }
    }
    kcheck!(clean && refused > 20);
    kcheck!(started.is_some_and(|p| wait_for(|| p.outcome() == Some(Outcome::Ended(7)))));

    // The same for tasks, past the stacks that were there already.
    let stacks = task::stacks().1 as u64;
    let mut tasks = 0;
    for frame in take().into_iter().flatten() {
        pmm::free_contig(frame, 1);
        while spawn().is_ok() {
            tasks += 1;
        }
    }
    kcheck!(tasks > stacks);

    while last.1 != 0 {
        let (at, count) = last;
        let piece = phys_to_virt(at, 4096).expect("test: RAM out of reach");
        // SAFETY: written above, and still ours.
        last = unsafe { piece.cast::<(u64, usize)>().read() };
        pmm::free_contig(at, count);
    }
    GO.store(true, Relaxed);
    kcheck!(wait_for(|| ENDED.load(Relaxed) == tasks));
}

pub fn run() {
    test_sleep();
    test_preemption();
    test_isolation();
    test_end();
    test_stack();
    test_no_memory();
}
