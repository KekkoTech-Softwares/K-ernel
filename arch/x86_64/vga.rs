// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// vga.rs — 80x25 text terminal: a grid of 2-byte cells, character in the low byte,
// colour in the high one. The VGA shows the ones at 0xB8000 by itself; where the
// screen is made of pixels, framebuffer.rs draws them.

use core::sync::atomic::{AtomicUsize, Ordering};

use super::framebuffer;
use super::io::outb;
use crate::RacyCell;
use crate::mm::paging::DIRECT_MAP;
use crate::multiboot::Framebuffer;

pub const WIDTH: usize = 80;
pub const HEIGHT: usize = 25;
const BUFFER: *mut u16 = (DIRECT_MAP + 0xB8000) as *mut u16;

struct Screen {
    row: usize,
    column: usize,
    attr: u8,
    /// Rows at the top that do not scroll.
    fixed: usize,
    cursor: bool,
}

impl Screen {
    const fn new(attr: u8) -> Self {
        Screen { row: 0, column: 0, attr, fixed: 0, cursor: true }
    }
}

static SCREEN: RacyCell<Screen> = RacyCell::new(Screen::new(0));

/// What is on the glass, so as to draw only what changes: writing there is slow, and
/// reading much more so.
static CELLS: RacyCell<[u16; WIDTH * HEIGHT]> = RacyCell::new([0; WIDTH * HEIGHT]);
/// None: the VGA, in text mode.
static PIXELS: RacyCell<Option<Framebuffer>> = RacyCell::new(None);
/// The cell with the cursor drawn in it.
static CURSOR: AtomicUsize = AtomicUsize::new(usize::MAX);

pub fn pixels() -> Option<Framebuffer> {
    // SAFETY: written once, by start(), before anybody asks.
    unsafe { *PIXELS.get() }
}

/// Once, first thing.
pub fn start(fb: Option<Framebuffer>) {
    // SAFETY: nothing has been written on the screen yet.
    unsafe { *PIXELS.get() = fb };
    if let Some(fb) = &fb {
        framebuffer::clear(fb);
    }
    // Not what is there, whatever it is: init() writes all of them.
    // SAFETY: as above.
    unsafe { *CELLS.get() = [u16::MAX; WIDTH * HEIGHT] };
    init();
}

/// The screen under the page that is open.
static COVERED: RacyCell<(Screen, [u16; WIDTH * HEIGHT])> =
    RacyCell::new((Screen::new(0), [0; WIDTH * HEIGHT]));

fn screen() -> &'static mut Screen {
    // SAFETY: one CPU, and every function below lets go of it before returning.
    // A panic from an interrupt can cut in halfway: row and column are always in
    // range, so the worst it can do is print in the wrong place.
    unsafe { &mut *SCREEN.get() }
}

impl Screen {
    fn blank(&self) -> u16 {
        self.cell(b' ')
    }

    fn cell(&self, c: u8) -> u16 {
        c as u16 | (self.attr as u16) << 8
    }

    fn store(&self, at: usize, cell: u16) {
        // SAFETY: as for SCREEN, and only these two functions use it.
        let known = unsafe { &mut (*CELLS.get())[at] };
        if core::mem::replace(known, cell) == cell {
            return;
        }
        match pixels() {
            Some(fb) => framebuffer::draw(&fb, at, cell, false),
            // Volatile: the effect is on the glass, where the compiler cannot see it.
            // SAFETY: inside the buffer, or the line above would have panicked. boot.s
            // mapped it.
            None => unsafe { BUFFER.add(at).write_volatile(cell) },
        }
    }

    fn load(&self, at: usize) -> u16 {
        // SAFETY: as above.
        unsafe { (*CELLS.get())[at] }
    }

    fn newline(&mut self) {
        self.column = 0;
        if self.row + 1 < HEIGHT {
            self.row += 1;
            return;
        }
        const LAST: usize = WIDTH * (HEIGHT - 1);
        for at in WIDTH * self.fixed..LAST {
            self.store(at, self.load(at + WIDTH));
        }
        for at in LAST..LAST + WIDTH {
            self.store(at, self.blank());
        }
    }

    fn put(&mut self, c: u8) {
        match c {
            b'\n' => self.newline(),
            b'\r' => self.column = 0,
            // One cell back, without touching it. The first one has no "back".
            0x08 if self.column > 0 => self.column -= 1,
            0x08 if self.row > 0 => (self.row, self.column) = (self.row - 1, WIDTH - 1),
            0x08 => {}
            b'\t' => loop {
                self.put(b' ');
                if self.column.is_multiple_of(4) {
                    break;
                }
            },
            _ => {
                self.store(self.row * WIDTH + self.column, self.cell(c));
                self.column += 1;
                if self.column == WIDTH {
                    self.newline();
                }
            }
        }
    }

    /// Port 0x3D4 selects a register of the video controller, 0x3D5 writes it.
    /// Registers 14 and 15 are the two halves of the cursor position.
    fn update_cursor(&self) {
        // Past the end it cannot be seen.
        let at = if self.cursor { self.row * WIDTH + self.column } else { WIDTH * HEIGHT };
        if let Some(fb) = pixels() {
            let before = CURSOR.swap(at, Ordering::Relaxed);
            if before != at && before < WIDTH * HEIGHT {
                framebuffer::draw(&fb, before, self.load(before), false);
            }
            if at < WIDTH * HEIGHT {
                framebuffer::draw(&fb, at, self.load(at), true);
            }
            return;
        }
        let [high, low] = (at as u16).to_be_bytes();
        // SAFETY: only moves the cursor.
        unsafe {
            outb(0x3D4, 14);
            outb(0x3D5, high);
            outb(0x3D4, 15);
            outb(0x3D5, low);
        }
    }
}

/// Empties the screen.
pub fn init() {
    let s = screen();
    *s = Screen::new(0x07); // light grey on black
    for at in 0..WIDTH * HEIGHT {
        s.store(at, s.blank());
    }
    s.update_cursor();
}

/// From here up, nothing scrolls away any more.
pub fn fix() {
    screen().fixed = screen().row;
}

/// The next character goes in the top left corner.
pub fn home() {
    let s = screen();
    (s.row, s.column) = (0, 0);
}

/// Opens an empty page over the screen, or closes it and the screen is as it was.
pub fn page(open: bool) {
    let s = screen();
    // SAFETY: as for SCREEN, and only this function uses it.
    let (covered, cells) = unsafe { &mut *COVERED.get() };
    if open {
        cells.iter_mut().enumerate().for_each(|(at, cell)| *cell = s.load(at));
        *covered = core::mem::replace(s, Screen { cursor: false, ..Screen::new(0x07) });
        (0..WIDTH * HEIGHT).for_each(|at| s.store(at, s.blank()));
    } else {
        *s = core::mem::replace(covered, Screen::new(0));
        cells.iter().enumerate().for_each(|(at, &cell)| s.store(at, cell));
    }
    s.update_cursor();
}

/// The number a character has in the font of the video card, code page 437.
pub fn glyph(c: char) -> u8 {
    match c {
        '\0'..='\x7F' => c as u8,
        'à' => 0x85,
        'è' => 0x8A,
        'é' => 0x82,
        'ì' => 0x8D,
        'ò' => 0x95,
        'ù' => 0x97,
        'ç' => 0x87,
        '°' => 0xF8,
        '§' => 0x15,
        '£' => 0x9C,
        '─' => 0xC4,
        '│' => 0xB3,
        '┌' => 0xDA,
        '┐' => 0xBF,
        '└' => 0xC0,
        '┘' => 0xD9,
        '┬' => 0xC2,
        '┴' => 0xC1,
        '█' => 0xDB,
        '▀' => 0xDF,
        '▄' => 0xDC,
        '░' => 0xB0,
        _ => b'?',
    }
}

pub fn put(c: char) {
    let s = screen();
    s.put(glyph(c));
    s.update_cursor();
}

/// Text colour, 0 to 15, on black.
pub fn set_color(color: u8) {
    screen().attr = color & 0x0F;
}
