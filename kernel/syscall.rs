// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// syscall.rs — what programs can ask for. Every argument is untrusted input.
//
// user/system.rs is the other side, with the same numbers.

use crate::console::kprint;
use crate::ktest::kcheck;
use crate::{TIMER_HZ, arch, input, task};

const UNKNOWN: u64 = 1;
const BAD_POINTER: u64 = 2;
const TOO_LONG: u64 = 3;

const MAX_TEXT: u64 = 4096;
const TICK_MS: u64 = 1000 / TIMER_HZ as u64;

/// Runs with interrupts on, on the stack the task has in the kernel. The answer is a
/// status, 0 when all went well, and a value.
pub fn dispatch(number: u64, a: u64, b: u64) -> (u64, u64) {
    match number {
        1 => say(a, b),
        2 => task::end_program(task::Outcome::Ended(a)),
        3 => {
            // In ticks, and a part of one is one.
            pause(a.div_ceil(TICK_MS), || false);
            (0, 0)
        }
        4 => (0, arch::timer_ticks() * TICK_MS),
        5 => {
            let mut key = None;
            pause(u64::MAX, || {
                key = task::take_key();
                key.is_some()
            });
            (0, key.unwrap_or('\0') as u64)
        }
        _ => (UNKNOWN, 0),
    }
}

/// Waits so many ticks, or for `done`, or for somebody to stop the program: the
/// way out of the kernel takes care of that one.
fn pause(ticks: u64, mut done: impl FnMut() -> bool) {
    let end = arch::timer_ticks().saturating_add(ticks);
    while !done() && !task::is_stopped() {
        match end.saturating_sub(arch::timer_ticks()) {
            0 => return,
            left => task::sleep(left.min(2) - 1),
        }
    }
}

/// How many bytes at the end are the start of a character that goes on.
fn unfinished(bytes: &[u8]) -> usize {
    let tail = bytes.iter().rev().take(3);
    match tail.enumerate().find(|(_, b)| **b & 0xC0 != 0x80) {
        Some((i, 0xC0..=0xDF)) if i < 1 => 1,
        Some((i, 0xE0..=0xEF)) if i < 2 => i + 1,
        Some((i, 0xF0..=0xFF)) if i < 3 => i + 1,
        _ => 0,
    }
}

/// A piece at a time, on the stack: a program must not be able to use up the memory
/// of the kernel.
fn say(at: u64, len: u64) -> (u64, u64) {
    if len > MAX_TEXT {
        return (TOO_LONG, 0);
    }
    let mut buffer = [0; 256];
    let mut done = 0;
    while done < len {
        let size = (len - done).min(256);
        let bytes = &mut buffer[..size as usize];
        if !at.checked_add(done).is_some_and(|at| task::read_user(at, bytes)) {
            return (BAD_POINTER, 0);
        }
        // The rest of it comes with the next piece, if there is one.
        let cut = if done + size < len { unfinished(bytes) } else { 0 };
        let whole = &bytes[..bytes.len() - cut];
        for chunk in whole.utf8_chunks() {
            for c in chunk.valid().chars() {
                // An escape sequence would give the program the whole terminal.
                kprint!("{}", if c == '\n' || input::is_text(c) { c } else { '?' });
            }
            if !chunk.invalid().is_empty() {
                kprint!("?");
            }
        }
        done += whole.len() as u64;
    }
    (0, 0)
}

pub fn test() {
    kcheck!(unfinished(b"abc") == 0 && unfinished(b"") == 0);
    kcheck!(unfinished(b"a\xC3") == 1 && unfinished(b"a\xC3\xA8") == 0);
    kcheck!(unfinished(b"\xE2\x82") == 2 && unfinished(b"\xE2\x82\xAC") == 0);
    kcheck!(unfinished(b"\xF0\x9F\x98") == 3 && unfinished(b"\x80\x80\x80\x80") == 0);
}
