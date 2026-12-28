// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// vga.rs — 80x25 text terminal: a grid of 2-byte cells at 0xB8000, character
// in the low byte, colour in the high one.
//
// Called from C; the declarations are in include/vga.h.

use core::ffi::c_char;

use super::DIRECT_MAP;
use super::io::outb;
use crate::RacyCell;

const WIDTH: usize = 80;
const HEIGHT: usize = 25;
const BUFFER: *mut u16 = (DIRECT_MAP + 0xB8000) as *mut u16;

struct Screen {
    row: usize,
    column: usize,
    attr: u8,
}

static SCREEN: RacyCell<Screen> = RacyCell::new(Screen { row: 0, column: 0, attr: 0 });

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

    /// Volatile: the effect is on the glass, where the compiler cannot see it.
    fn store(&self, at: usize, cell: u16) {
        assert!(at < WIDTH * HEIGHT);
        // SAFETY: inside the buffer, which boot.s mapped.
        unsafe { BUFFER.add(at).write_volatile(cell) }
    }

    fn load(&self, at: usize) -> u16 {
        assert!(at < WIDTH * HEIGHT);
        // SAFETY: as above.
        unsafe { BUFFER.add(at).read_volatile() }
    }

    fn newline(&mut self) {
        self.column = 0;
        if self.row + 1 < HEIGHT {
            self.row += 1;
            return;
        }
        const LAST: usize = WIDTH * (HEIGHT - 1);
        for at in 0..LAST {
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
        let [high, low] = ((self.row * WIDTH + self.column) as u16).to_be_bytes();
        // SAFETY: only moves the cursor.
        unsafe {
            outb(0x3D4, 14);
            outb(0x3D5, high);
            outb(0x3D4, 15);
            outb(0x3D5, low);
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn vga_init() {
    let s = screen();
    *s = Screen { row: 0, column: 0, attr: 0x07 }; // light grey on black
    for at in 0..WIDTH * HEIGHT {
        s.store(at, s.blank());
    }
    s.update_cursor();
}

#[unsafe(no_mangle)]
extern "C" fn vga_putchar(c: c_char) {
    let s = screen();
    s.put(c as u8);
    s.update_cursor();
}

#[unsafe(no_mangle)]
extern "C" fn vga_set_color(fg: u32, bg: u32) {
    screen().attr = (fg | bg << 4) as u8;
}

#[unsafe(no_mangle)]
extern "C" fn vga_get_color() -> u8 {
    screen().attr
}

#[unsafe(no_mangle)]
extern "C" fn vga_set_attr(attr: u8) {
    screen().attr = attr;
}
