// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// user_test.rs — self tests for programs: one that tries what must not work, and the
// kernel that is still there afterwards. They need the timer, as task_test.rs.

use alloc::vec::Vec;

use crate::elf::Elf;
use crate::ktest::kcheck;
use crate::mm::pmm;
use crate::mm::space::Space;
use crate::program::{self, TRIAL};
use crate::task::{self, Outcome, Program};

fn start(which: u64) -> Option<Program> {
    task::start_program("trial", TRIAL, which).ok()
}

fn wait(program: &Program) -> Option<Outcome> {
    (0..500).find_map(|_| {
        task::sleep(1);
        program.outcome()
    })
}

fn outcome(which: u64) -> Option<Outcome> {
    wait(&start(which)?)
}

fn test_elf() {
    kcheck!(Elf::new(TRIAL).is_some_and(|e| e.segments().count() == 3));
    let ok = |bytes: &[u8]| Elf::new(bytes).is_some_and(|e| Space::load(&e).is_ok());
    let free = pmm::free_frames();
    kcheck!(ok(TRIAL));
    kcheck!(pmm::free_frames() == free);

    let mut b: Vec<u8> = TRIAL.into();
    let headers = u64::from_le_bytes(*b[32..].first_chunk().unwrap()) as usize;
    let mut with = |at: usize, value: &[u8]| {
        let before: Vec<u8> = b[at..at + value.len()].into();
        b[at..at + value.len()].copy_from_slice(value);
        let result = ok(&b);
        b[at..at + value.len()].copy_from_slice(&before);
        result
    };
    kcheck!(!with(18, &[3, 0])); // another machine
    kcheck!(!with(headers + 4, &[7])); // writable and executable
    kcheck!(!with(headers + 4, &[4])); // starts where nothing can be executed
    kcheck!(!with(headers + 16, &0xFFFF_FFFF_8000_0000u64.to_le_bytes())); // over the kernel
    kcheck!(!with(headers + 16, &0x7FFF_FFFF_F000u64.to_le_bytes()));
    kcheck!(!with(headers + 16, &0u64.to_le_bytes()));
    kcheck!(!with(headers + 56 + 16, &0x40_0000u64.to_le_bytes())); // over another piece
    kcheck!(!with(headers + 40, &u64::MAX.to_le_bytes()));
    kcheck!(!with(headers + 40, &(1u64 << 30).to_le_bytes())); // too big
    kcheck!(!with(headers + 32, &u64::MAX.to_le_bytes()));
    kcheck!(!with(headers + 8, &u64::MAX.to_le_bytes()));

    // Any word of the headers turned into garbage: the answer does not matter,
    // coming back does, with all the memory.
    for at in (0..headers + 3 * 56).step_by(4) {
        for garbage in [0, 1, 0x1000, u32::MAX, 0x7FFF_FFFF] {
            with(at, &u32::to_le_bytes(garbage));
        }
    }
    kcheck!((0..headers + 3 * 56).all(|cut| !ok(&TRIAL[..cut])));
    drop(b);
    kcheck!(pmm::free_frames() == free);
}

pub fn run() {
    test_elf();

    kcheck!(outcome(0) == Some(Outcome::Ended(7)));
    let free = pmm::free_frames();
    // All stopped, each for its own reason: none gets to its end.
    kcheck!((1..=15).chain(24..=25).all(|which| matches!(outcome(which), Some(Outcome::Fault { .. }))));
    // Where they say they were stopped.
    let address = |which| match outcome(which) {
        Some(Outcome::Fault { address, .. }) => address,
        _ => None,
    };
    kcheck!(address(1) == Some(0xFFFF_FFFF_8000_0000));
    kcheck!(address(3) == Some(0xFFFF_C000_0001_0000));
    kcheck!(address(5) == Some(0));
    kcheck!(address(9).is_some_and(|a| (0x7FFE_FFFE_0000..0x7FFE_FFFF_0000).contains(&a)));

    kcheck!(outcome(16) == Some(Outcome::Ended(0))); // flags
    kcheck!(outcome(17) == Some(Outcome::Ended(0))); // pointers
    kcheck!(outcome(18) == Some(Outcome::Ended(0))); // calls that do not exist
    kcheck!(outcome(20) == Some(Outcome::Ended(0))); // a nap

    // Registers, with others taking turns, each in the same place of its own memory.
    let several: Vec<_> = (0..3).filter_map(|_| start(19)).collect();
    kcheck!(several.len() == 3);
    kcheck!(several.iter().all(|p| wait(p) == Some(Outcome::Ended(0))));

    // What one leaves in the registers, the next must not find.
    let writer = start(26);
    task::sleep(3);
    kcheck!(writer.as_ref().is_some_and(|p| p.outcome().is_none()));
    kcheck!(outcome(27) == Some(Outcome::Ended(0)));
    writer.iter().for_each(|p| p.stop());
    kcheck!(writer.is_some_and(|p| wait(&p) == Some(Outcome::Stopped)));
    kcheck!(outcome(27) == Some(Outcome::Ended(0)));

    // One that never ends, one that waits for a key, one that sleeps for ever.
    for which in 21..=23 {
        let program = start(which);
        task::sleep(3);
        kcheck!(program.as_ref().is_some_and(|p| p.outcome().is_none()));
        program.iter().for_each(|p| p.stop());
        kcheck!(program.is_some_and(|p| wait(&p) == Some(Outcome::Stopped)));
    }
    let program = start(22);
    program.iter().for_each(|p| p.press('x'));
    kcheck!(program.is_some_and(|p| wait(&p) == Some(Outcome::Ended(0))));

    // More at once means more stacks, and those are kept: otherwise nothing is lost.
    let again = pmm::free_frames();
    kcheck!((0..15).all(|which| outcome(which).is_some()));
    kcheck!(pmm::free_frames() == again && free - again <= 2 * 8 + 4);
    kcheck!(program::PROGRAMS.iter().all(|p| Elf::new(p.1).is_some()));
}
