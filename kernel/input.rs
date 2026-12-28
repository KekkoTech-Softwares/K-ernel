// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// input.rs — what is typed, from whatever device it comes.
//
// Drivers push bytes from their interrupt handlers; the rest of the kernel takes
// them out when it has time. Nobody vouches for what is in there.

use alloc::string::String;

use crate::console::kprint;
use crate::ktest::kcheck;
use crate::lock::Lock;
use crate::{TIMER_HZ, arch, task};

const SIZE: usize = 256;
/// More than this on one line is not taken: with the prompt, it fits the screen.
const LINE: usize = 76;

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

/// For drivers, from their interrupt handlers. Text is UTF-8.
pub fn push(byte: u8) {
    // Terminals send these two for Enter and Backspace.
    let byte = match byte {
        b'\r' => b'\n',
        0x7F => 0x08,
        other => other,
    };
    QUEUE.with(|q| q.push(byte));
}

/// Characters out of bytes: what is not UTF-8 is dropped, and the next good one
/// is read whatever came before it.
struct Utf8 {
    bytes: [u8; 4],
    len: usize,
}

impl Utf8 {
    const fn new() -> Self {
        Utf8 { bytes: [0; 4], len: 0 }
    }

    fn feed(&mut self, byte: u8) -> Option<char> {
        let continues = byte & 0xC0 == 0x80;
        if !continues || self.len == 4 {
            self.len = 0;
        }
        if continues && self.len == 0 {
            return None;
        }
        self.bytes[self.len] = byte;
        self.len += 1;
        core::str::from_utf8(&self.bytes[..self.len]).ok()?.chars().next()
    }
}

/// What was typed, if anything.
pub fn read() -> Option<char> {
    static UTF8: Lock<Utf8> = Lock::new(Utf8::new());
    while let Some(byte) = QUEUE.with(Queue::pop) {
        if let Some(c) = UTF8.with(|u| u.feed(byte)) {
            return Some(c);
        }
    }
    None
}

/// Drops what is waiting to be read: a queue's worth, not whatever keeps coming.
fn forget() {
    QUEUE.with(|q| q.len = 0);
}

/// Waits for it until that tick of the timer.
// ponytail: looks again at every tick, 10 ms. A task that sleeps until there is
// something to read, when more than one needs it.
pub fn wait_until(tick: u64) -> Option<char> {
    loop {
        let c = read();
        if c.is_some() || arch::timer_ticks() >= tick {
            return c;
        }
        task::sleep(1);
    }
}

pub fn wait() -> char {
    loop {
        if let Some(c) = wait_until(u64::MAX) {
            return c;
        }
    }
}

/// Keyboards do not say what is printed on their keys: they send positions, the
/// same for all. So one key is asked for, that sits in a different place on each.
/// Not for long: a server may have nobody in front of it.
pub fn choose_keymap() {
    if arch::keymap().is_none() {
        return;
    }
    kprint!("  {:<12}press the - key, not the keypad's (5 s, Enter for us): ", "keyboard");
    arch::guess_keymap(); // whatever was typed before the question
    forget();
    let end = arch::timer_ticks() + 5 * TIMER_HZ as u64;
    let mut chosen = 0;
    while arch::timer_ticks() < end {
        if let Some(guess) = arch::guess_keymap() {
            chosen = guess;
            break;
        }
        if read() == Some('\n') {
            break;
        }
        task::sleep(1);
    }
    forget(); // the answer is not a command
    arch::set_keymap(chosen);
    kprint!("{}\n", arch::KEYMAPS[chosen]);
}

/// Characters past ASCII that can be typed: the ones a PC screen can show.
pub const EXTRA: &str = "àèéìòùç°§£";

#[derive(Debug, PartialEq)]
enum Echo {
    Nothing,
    Character(char),
    Erase,
    NewLine,
}

/// The line being typed.
pub struct Line(String);

impl Line {
    pub const fn new() -> Self {
        Line(String::new())
    }

    fn feed(&mut self, c: char) -> Echo {
        match c {
            '\n' => Echo::NewLine,
            '\x08' if self.0.pop().is_some() => Echo::Erase,
            // Printable ones only: an escape sequence would be obeyed by the
            // terminal at the other end.
            _ if (matches!(c, ' '..='~') || EXTRA.contains(c)) && self.0.chars().count() < LINE => {
                self.0.push(c);
                Echo::Character(c)
            }
            _ => Echo::Nothing,
        }
    }

    /// Shows on every device what was typed on any. True when the line is over.
    pub fn echo(&mut self, c: char) -> bool {
        match self.feed(c) {
            Echo::Nothing => {}
            Echo::Character(c) => kprint!("{c}"),
            Echo::Erase => kprint!("\x08 \x08"),
            Echo::NewLine => {
                kprint!("\n");
                return true;
            }
        }
        false
    }

    /// The line, leaving an empty one.
    pub fn take(&mut self) -> String {
        core::mem::take(&mut self.0)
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

    let read = |bytes: &[u8]| {
        let mut utf8 = Utf8::new();
        bytes.iter().filter_map(|&b| utf8.feed(b)).collect::<String>()
    };
    kcheck!(read(b"a\xC3\xA8b\xE2\x82\xAC") == "a\u{E8}b\u{20AC}");
    // Cut short, never started, too long, a surrogate: the next one is safe.
    kcheck!(read(b"\xC3a\x80\x80b\xFF\x80\x80\x80\x80\x80c\xED\xA0\x80d") == "abcd");
    kcheck!(read(b"\xC3\xC3\xA8") == "\u{E8}");

    let mut line = Line::new();
    kcheck!(line.feed('\x08') == Echo::Nothing); // nothing of ours to erase
    kcheck!(line.feed('a') == Echo::Character('a') && line.feed('\x08') == Echo::Erase);
    kcheck!(line.feed('\x08') == Echo::Nothing);
    kcheck!(line.feed('\x1B') == Echo::Nothing && line.feed('\u{9B}') == Echo::Nothing);
    kcheck!(line.feed('\u{E8}') == Echo::Character('\u{E8}') && line.feed('\x08') == Echo::Erase);
    kcheck!((0..76).all(|_| line.feed('a') != Echo::Nothing) && line.feed('a') == Echo::Nothing);
    kcheck!(line.feed('\n') == Echo::NewLine && line.take().len() == 76);
    kcheck!(line.feed('\x08') == Echo::Nothing);
}
