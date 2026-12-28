// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// input.rs — what is typed, from whatever device it comes.
//
// Drivers push bytes from their interrupt handlers; the rest of the kernel takes
// them out when it has time. Nobody vouches for what is in there.

use crate::console::kprint;
use crate::ktest::kcheck;
use crate::lock::Lock;

const SIZE: usize = 256;
/// More than this on one line is not taken.
const LINE: usize = 78;

struct Queue {
    bytes: [u8; SIZE],
    first: usize,
    len: usize,
}

impl Queue {
    const fn new() -> Self {
        Queue { bytes: [0; SIZE], first: 0, len: 0 }
    }

    /// Full means nobody is listening: the new byte is the one to lose.
    fn push(&mut self, byte: u8) {
        if self.len < SIZE {
            self.bytes[(self.first + self.len) % SIZE] = byte;
            self.len += 1;
        }
    }

    fn pop(&mut self) -> Option<u8> {
        self.len = self.len.checked_sub(1)?;
        let byte = self.bytes[self.first];
        self.first = (self.first + 1) % SIZE;
        Some(byte)
    }
}

static QUEUE: Lock<Queue> = Lock::new(Queue::new());

/// For drivers, from their interrupt handlers.
pub fn push(byte: u8) {
    // Terminals send these two for Enter and Backspace.
    let byte = match byte {
        b'\r' => b'\n',
        0x7F => 0x08,
        other => other,
    };
    QUEUE.with(|q| q.push(byte));
}

pub fn read() -> Option<u8> {
    QUEUE.with(Queue::pop)
}

#[derive(Debug, PartialEq)]
enum Echo {
    Nothing,
    Character(char),
    Erase,
    NewLine,
}

/// The line being typed: how long it is, so that Backspace stops at its start.
pub struct Line(usize);

impl Line {
    pub const fn new() -> Self {
        Line(0)
    }

    fn feed(&mut self, byte: u8) -> Echo {
        match byte {
            b'\n' => {
                self.0 = 0;
                Echo::NewLine
            }
            0x08 if self.0 > 0 => {
                self.0 -= 1;
                Echo::Erase
            }
            // Printable ones only: an escape sequence would be obeyed by the
            // terminal at the other end.
            b' '..=b'~' if self.0 < LINE => {
                self.0 += 1;
                Echo::Character(byte as char)
            }
            _ => Echo::Nothing,
        }
    }

    /// Shows on every device what was typed on any.
    pub fn echo(&mut self, byte: u8) {
        match self.feed(byte) {
            Echo::Nothing => {}
            Echo::Character(c) => kprint!("{c}"),
            Echo::Erase => kprint!("\x08 \x08"),
            Echo::NewLine => kprint!("\n"),
        }
    }
}

pub fn test() {
    let mut q = Queue::new();
    kcheck!(q.pop().is_none());
    (0..300).for_each(|i| q.push(i as u8));
    kcheck!((0..100).all(|i| q.pop() == Some(i as u8)));
    (0..100).for_each(|_| q.push(b'x')); // past the end of the array, and around
    kcheck!((100..256).all(|i| q.pop() == Some(i as u8)));
    kcheck!((0..100).all(|_| q.pop() == Some(b'x')) && q.pop().is_none());

    let mut line = Line::new();
    kcheck!(line.feed(0x08) == Echo::Nothing); // nothing of ours to erase
    kcheck!(line.feed(b'a') == Echo::Character('a') && line.feed(0x08) == Echo::Erase);
    kcheck!(line.feed(0x08) == Echo::Nothing);
    kcheck!(line.feed(0x1B) == Echo::Nothing && line.feed(0xE8) == Echo::Nothing);
    kcheck!((0..78).all(|_| line.feed(b'a') != Echo::Nothing) && line.feed(b'a') == Echo::Nothing);
    kcheck!(line.feed(b'\n') == Echo::NewLine && line.feed(0x08) == Echo::Nothing);
}
