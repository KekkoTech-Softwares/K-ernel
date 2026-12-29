// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// keyboard.rs — from the keys pressed to the characters they write.
//
// Drivers say which keys in "scan code set 1", the way PCs always have: one byte per
// key, bit 7 set when it is released, 0xE0 in front of the keys added after 1984.
// ponytail: all keyboards are one. Shift on the first and a letter on the second is a
// capital letter; it takes a person with two keyboards to notice.

use core::sync::atomic::{AtomicBool, Ordering};

use crate::input;
use crate::ktest::kcheck;
use crate::lock::Lock;

pub const KEYMAPS: &[&str] = &["us", "it"];
const ITALIAN: usize = 1;

/// Where the Italian layout differs: scan code, then alone, with Shift, with AltGr
/// and with both.
// ponytail: no euro sign, the font of the screen has none.
const ITALIAN_KEYS: &[(u8, [char; 4])] = &[
    (0x03, ['2', '"', '\0', '\0']),
    (0x04, ['3', '£', '\0', '\0']),
    (0x07, ['6', '&', '\0', '\0']),
    (0x08, ['7', '/', '{', '\0']),
    (0x09, ['8', '(', '[', '\0']),
    (0x0A, ['9', ')', ']', '\0']),
    (0x0B, ['0', '=', '}', '\0']),
    (0x0C, ['\'', '?', '`', '\0']),
    (0x0D, ['ì', '^', '~', '\0']),
    (0x1A, ['è', 'é', '[', '{']),
    (0x1B, ['+', '*', ']', '}']),
    (0x27, ['ò', 'ç', '@', '\0']),
    (0x28, ['à', '°', '#', '\0']),
    (0x29, ['\\', '|', '\0', '\0']),
    (0x2B, ['ù', '§', '\0', '\0']),
    (0x33, [',', ';', '\0', '\0']),
    (0x34, ['.', ':', '\0', '\0']),
    (0x35, ['-', '_', '\0', '\0']),
    (0x56, ['<', '>', '\0', '\0']),
];

/// US layout, by scan code; 0 is a key that writes nothing.
const PLAIN: &[u8; 0x57] = b"\0\x1b1234567890-=\x08\tqwertyuiop[]\n\0asdfghjkl;'`\0\\zxcvbnm,./\0*\0 \
\0\0\0\0\0\0\0\0\0\0\0\0\0789-456+1230.\0\0\\";
const SHIFTED: &[u8; 0x57] = b"\0\x1b!@#$%^&*()_+\x08\tQWERTYUIOP{}\n\0ASDFGHJKL:\"~\0|ZXCVBNM<>?\0*\0 \
\0\0\0\0\0\0\0\0\0\0\0\0\0789-456+1230.\0\0|";

struct Decoder {
    left_shift: bool,
    right_shift: bool,
    control: bool,
    alt_gr: bool,
    caps_lock: bool,
    /// The last byte was 0xE0.
    extended: bool,
    /// Bytes still to ignore: Pause sends 0xE1 and two more, twice.
    skip: u8,
    /// Of KEYMAPS.
    keymap: usize,
    /// The one that has a - on a key just pressed.
    guess: Option<usize>,
}

impl Decoder {
    const fn new() -> Self {
        Decoder {
            left_shift: false,
            right_shift: false,
            control: false,
            alt_gr: false,
            caps_lock: false,
            extended: false,
            skip: 0,
            keymap: 0,
            guess: None,
        }
    }

    /// The character typed, if this byte completes one.
    fn feed(&mut self, byte: u8) -> Option<char> {
        if self.skip > 0 {
            self.skip -= 1;
            return None;
        }
        let extended = core::mem::take(&mut self.extended);
        let (key, pressed) = (byte & 0x7F, byte & 0x80 == 0);
        match (byte, key) {
            (0xE0, _) => self.extended = true,
            (0xE1, _) => self.skip = 2,
            (_, 0x1D) => self.control = pressed,
            (_, 0x38) if extended => self.alt_gr = pressed,
            (0x48, _) if extended => return Some(input::UP),
            (0x50, _) if extended => return Some(input::DOWN),
            // Of the other extended ones only these write: Enter and / of the keypad.
            // The others include shifts that nobody pressed.
            _ if extended && !matches!(key, 0x1C | 0x35) => {}
            (_, 0x2A) => self.left_shift = pressed,
            (_, 0x36) => self.right_shift = pressed,
            (0x3A, _) => self.caps_lock = !self.caps_lock,
            // Ctrl-C, as terminals send it.
            (0x2E, _) if self.control && !self.alt_gr => return Some('\x03'),
            _ if pressed && (!self.control || self.alt_gr) => {
                match key {
                    0x0C => self.guess = Some(0),
                    0x35 if !extended => self.guess = Some(ITALIAN),
                    _ => {}
                }
                let shift = (self.left_shift || self.right_shift) && !extended;
                let special = ITALIAN_KEYS.iter().find(|k| k.0 == key);
                if self.keymap == ITALIAN && !extended {
                    if let Some((_, characters)) = special {
                        let c = characters[shift as usize + 2 * self.alt_gr as usize];
                        return (c != '\0').then_some(c);
                    }
                    if self.alt_gr {
                        return None;
                    }
                }
                let plain = *PLAIN.get(key as usize)?;
                let upper = shift != (self.caps_lock && plain.is_ascii_lowercase());
                let table = if upper { SHIFTED } else { PLAIN };
                return table.get(key as usize).filter(|&&c| c != 0).map(|&c| c as char);
            }
            _ => {}
        }
        None
    }
}

static DECODER: Lock<Decoder> = Lock::new(Decoder::new());
static PRESENT: AtomicBool = AtomicBool::new(false);

/// The layout in use, by its place in KEYMAPS. None: there is no keyboard.
pub fn keymap() -> Option<usize> {
    PRESENT.load(Ordering::Relaxed).then(|| DECODER.with(|d| d.keymap))
}

pub fn set_keymap(keymap: usize) {
    assert!(keymap < KEYMAPS.len());
    DECODER.with(|d| d.keymap = keymap);
}

/// The layout of whoever pressed what they call -, since the last time we asked.
pub fn guess_keymap() -> Option<usize> {
    DECODER.with(|d| d.guess.take())
}

/// There is one, from now on.
pub fn announce() {
    PRESENT.store(true, Ordering::Relaxed);
}

fn write(c: char) {
    c.encode_utf8(&mut [0; 4]).bytes().for_each(input::push);
}

/// For drivers that get a byte at a time.
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub fn feed(byte: u8) {
    DECODER.with(|d| d.feed(byte)).into_iter().for_each(write);
}

/// For those that know the whole of it: another keyboard may be in the middle of its own.
pub fn feed_whole(bytes: &[u8]) {
    DECODER.with(|d| {
        let middle = (d.extended, d.skip);
        (d.extended, d.skip) = (false, 0);
        bytes.iter().filter_map(|&b| d.feed(b)).for_each(write);
        (d.extended, d.skip) = middle;
    });
}

pub fn test() {
    let typed_on = |keymap, codes: &[u8]| {
        let mut decoder = Decoder::new();
        decoder.keymap = keymap;
        codes.iter().filter_map(|&code| decoder.feed(code)).collect::<alloc::string::String>()
    };
    let typed = |codes: &[u8]| typed_on(0, codes);
    kcheck!(typed(&[0x1E, 0x9E, 0x30, 0x39, 0x1C]) == "ab \n");
    // Shift, either one, until it is released.
    kcheck!(typed(&[0x2A, 0x1E, 0x02, 0xAA, 0x1E]) == "A!a");
    kcheck!(typed(&[0x2A, 0x36, 0xAA, 0x1E, 0xB6, 0x1E]) == "Aa");
    // Caps Lock: letters only, and shift turns it round.
    kcheck!(typed(&[0x3A, 0xBA, 0x1E, 0x02, 0x2A, 0x1E, 0x02]) == "A1a!");
    // Arrows are not the digits they share a code with, and most write nothing.
    kcheck!(typed(&[0xE0, 0x48, 0xE0, 0xC8, 0x48, 0xE0, 0x50, 0xE0, 0x4B]) == "\u{F700}8\u{F701}");
    // The shift some keys pretend to press, and the keypad's slash.
    kcheck!(typed(&[0xE0, 0x2A, 0x1E, 0xE0, 0x35]) == "a/");
    // Pause, then a letter.
    kcheck!(typed(&[0xE1, 0x1D, 0x45, 0xE1, 0x9D, 0xC5, 0x1E]) == "a");
    // Italian: the - and the / change places with others, but not on the keypad.
    kcheck!(typed_on(1, &[0x35, 0x0C, 0x2A, 0x08, 0x0C, 0xAA, 0xE0, 0x35, 0x4A]) == "-'/?/-");
    kcheck!(typed_on(1, &[0x1A, 0x28, 0x27, 0x2B, 0x0D, 0x2A, 0x1A]) == "\u{E8}\u{E0}\u{F2}\u{F9}\u{EC}\u{E9}");
    // AltGr, with Shift too, until it is released. On its own it writes nothing.
    kcheck!(typed_on(1, &[0xE0, 0x38, 0x27, 0x28, 0x1E, 0x2A, 0x1A, 0xE0, 0xB8, 0xAA, 0x1E]) == "@#{a");
    kcheck!(typed(&[0x56, 0x0C, 0x35]) == "\\-/");

    kcheck!(typed(&[0x1D, 0x2E, 0x1E, 0x9D, 0x2E]) == "\x03c");

    let guess = |codes: &[u8]| {
        let mut decoder = Decoder::new();
        for &code in codes {
            decoder.feed(code);
        }
        decoder.guess
    };
    kcheck!(guess(&[0x0C]) == Some(0) && guess(&[0x35]) == Some(1));
    // The keypad has them in the same place on both; a release is not an answer.
    kcheck!(guess(&[0x4A, 0xE0, 0x35, 0x8C, 0xB5, 0x1E]).is_none());

    // Every byte, in every state: no key is outside the tables.
    for keymap in 0..2 {
        let mut decoder = Decoder::new();
        decoder.keymap = keymap;
        let codes = (0..=0xFFFFu32).map(|i| (i * 167 >> 3) as u8);
        kcheck!(codes.filter(|&code| decoder.feed(code).is_some()).count() > 0);
    }
}
