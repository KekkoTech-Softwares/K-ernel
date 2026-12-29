// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// input.rs — what is typed, from whatever device it comes.
//
// Drivers push bytes from their interrupt handlers; the rest of the kernel takes
// them out when it has time. Nobody vouches for what is in there.

use alloc::string::String;
use alloc::vec::Vec;

use crate::console::{self, Color, kprint, krow};
use crate::ktest::kcheck;
use crate::lock::Lock;
use crate::{TIMER_HZ, arch, keyboard, task};

const SIZE: usize = 256;
/// More than this on one line is not taken: with the prompt, it fits the screen.
const LINE: usize = 68;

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

/// Two keys that are no character, with numbers Unicode leaves to whoever wants them.
pub const UP: char = '\u{F700}';
pub const DOWN: char = '\u{F701}';

const ESCAPE: char = '\x1b';

/// Terminals send the arrows as an escape, a bracket and a letter. Those two become
/// one key each, and every other sequence disappears.
#[derive(Clone, Copy, PartialEq)]
enum Sequence {
    None,
    /// An escape, and nothing else so far.
    Started,
    /// After the bracket. `bare`: nothing since.
    Inside { bare: bool },
}

impl Sequence {
    fn feed(&mut self, c: char) -> Option<char> {
        let before = core::mem::replace(self, Sequence::None);
        match (before, c) {
            (_, ESCAPE) => *self = Sequence::Started,
            (Sequence::Started, '[' | 'O') => *self = Sequence::Inside { bare: true },
            (Sequence::Inside { .. }, ' '..='?') => *self = Sequence::Inside { bare: false },
            (Sequence::Inside { bare: true }, 'A') => return Some(UP),
            (Sequence::Inside { bare: true }, 'B') => return Some(DOWN),
            (Sequence::Inside { .. }, '@'..='~') => {}
            _ => return Some(c),
        }
        None
    }
}

struct Reader {
    utf8: Utf8,
    sequence: Sequence,
    /// When the last byte came.
    last: u64,
}

/// What was typed, if anything.
pub fn read() -> Option<char> {
    static READER: Lock<Reader> =
        Lock::new(Reader { utf8: Utf8::new(), sequence: Sequence::None, last: 0 });
    READER.with(|r| {
        while let Some(byte) = QUEUE.with(Queue::pop) {
            r.last = arch::timer_ticks();
            if let Some(c) = r.utf8.feed(byte).and_then(|c| r.sequence.feed(c)) {
                return Some(c);
            }
        }
        // Nothing followed for a while: it was the Esc key.
        let alone = r.sequence == Sequence::Started && arch::timer_ticks() > r.last + 2;
        alone.then(|| {
            r.sequence = Sequence::None;
            ESCAPE
        })
    })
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

/// The question detect_keymap() waits an answer to. `current` is what stays without one.
pub fn question(current: usize) -> String {
    let otherwise = alloc::format!("Enter, or nothing: {}.", keyboard::KEYMAPS[current]);
    alloc::format!(
        "  ┌──────────────────────────────────────────────────────────┐
  │                                                          │
  │      PRESS THE  [ - ]  KEY  to set up your keyboard      │
  │                                                          │
  │   The one near the letters, not on the keypad.           │
  │   You have 5 seconds. {otherwise:<35}│
  │                                                          │
  └──────────────────────────────────────────────────────────┘
"
    )
}

/// Keyboards do not say what is printed on their keys: they send positions, the
/// same for all. So one key is asked for, that sits in a different place on each.
/// Not for long: a server may have nobody in front of it.
pub fn choose_keymap() {
    let Some(current) = keyboard::keymap() else { return };
    // Not in the log: the answer is enough there.
    let before = console::set_channels(console::DEVICES);
    console::colored(Color::Yellow, format_args!("\n{}\n", question(current)));
    console::set_channels(before);
    krow!("keyboard", "{}", keyboard::KEYMAPS[detect_keymap(current)]);
}

/// Waits for the answer, and uses it. Without one, `chosen`.
pub fn detect_keymap(mut chosen: usize) -> usize {
    keyboard::guess_keymap(); // whatever was typed before the question
    forget();
    let end = arch::timer_ticks() + 5 * TIMER_HZ as u64;
    while arch::timer_ticks() < end {
        if let Some(guess) = keyboard::guess_keymap() {
            chosen = guess;
            break;
        }
        if read() == Some('\n') {
            break;
        }
        task::sleep(1);
    }
    forget(); // the answer is not a command
    keyboard::set_keymap(chosen);
    chosen
}

/// Characters past ASCII that can be typed: the ones a PC screen can show.
pub const EXTRA: &str = "àèéìòùç°§£";

/// Something to show, and not a command for the terminal.
pub fn is_text(c: char) -> bool {
    matches!(c, ' '..='~') || EXTRA.contains(c)
}

#[derive(Debug, PartialEq)]
enum Echo {
    Nothing,
    Character(char),
    Erase,
    NewLine,
    /// Another line altogether, in place of one with so many characters.
    Replace(usize),
}

/// How many old lines are kept.
const HISTORY: usize = 32;

/// The line being typed, and the ones before it.
pub struct Line {
    text: String,
    /// The oldest first.
    history: Vec<String>,
    /// Which one is being looked at: past the end is the new one...
    at: usize,
    /// ...that waits here in the meantime.
    draft: String,
}

impl Line {
    pub const fn new() -> Self {
        Line { text: String::new(), history: Vec::new(), at: 0, draft: String::new() }
    }

    fn show(&mut self, at: usize) -> Echo {
        let shown = self.text.chars().count();
        if self.at == self.history.len() {
            self.draft = core::mem::take(&mut self.text);
        }
        self.at = at;
        self.text = self.history.get(at).unwrap_or(&self.draft).clone();
        Echo::Replace(shown)
    }

    fn feed(&mut self, c: char) -> Echo {
        match c {
            '\n' => Echo::NewLine,
            UP if self.at > 0 => self.show(self.at - 1),
            DOWN if self.at < self.history.len() => self.show(self.at + 1),
            '\x08' if self.text.pop().is_some() => Echo::Erase,
            // Printable ones only: an escape sequence would be obeyed by the
            // terminal at the other end.
            _ if is_text(c) && self.text.chars().count() < LINE => {
                self.text.push(c);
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
            Echo::Replace(shown) => {
                (0..shown).for_each(|_| kprint!("\x08 \x08"));
                kprint!("{}", self.text);
            }
            Echo::NewLine => {
                kprint!("\n");
                return true;
            }
        }
        false
    }

    /// The line, leaving an empty one. This one can be found again with the arrows.
    pub fn take(&mut self) -> String {
        let text = core::mem::take(&mut self.text);
        if !text.trim().is_empty() && self.history.last() != Some(&text) {
            if self.history.len() == HISTORY {
                self.history.remove(0);
            }
            self.history.push(text.clone());
        }
        self.at = self.history.len();
        text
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
    kcheck!((0..68).all(|_| line.feed('a') != Echo::Nothing) && line.feed('a') == Echo::Nothing);
    kcheck!(line.feed('\n') == Echo::NewLine && line.take().len() == 68);
    kcheck!(line.feed('\x08') == Echo::Nothing);

    let keys = |text: &str| {
        let mut sequence = Sequence::None;
        text.chars().filter_map(|c| sequence.feed(c)).collect::<String>()
    };
    kcheck!(keys("a\x1b[Ab\x1bOBc") == "a\u{F700}b\u{F701}c");
    // The others vanish whole, and do not take a new line with them.
    kcheck!(keys("\x1b[31mx\x1b[1;5Ay\x1b[3~z\x1b[12\nw") == "xyz\nw");

    let mut line = Line::new();
    let mut enter = |text: &str| {
        text.chars().for_each(|c| {
            line.feed(c);
        });
        line.take()
    };
    kcheck!(enter("\u{F700}\u{F701}one") == "one"); // nothing to go back to yet
    kcheck!(enter("two") == "two" && enter("two") == "two" && enter("  ") == "  ");
    kcheck!(enter("\u{F700}\u{F700}") == "one"); // two is there once, blanks are not
    kcheck!(enter("\u{F700}\u{F700}\u{F700}\u{F700}\u{F700}") == "one"); // stops at the first
    kcheck!(enter("dra\u{F700}\u{F700}\u{F701}\u{F701}\u{F701}ft") == "draft"); // still there
    kcheck!(enter("\u{F700}s\x08\x08s") == "drafs"); // changed, and the old one is not
    kcheck!(enter("\u{F700}\u{F700}") == "draft");
    (0..100).for_each(|i| drop(enter(&alloc::format!("{i}"))));
    kcheck!(line.history.len() == 32 && line.history[31] == "99");
}
