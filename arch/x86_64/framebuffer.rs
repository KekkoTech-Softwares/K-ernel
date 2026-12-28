// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// framebuffer.rs — the text screen of vga.rs drawn in pixels, for the machines whose
// firmware is UEFI: those have no text mode.
//
// font.cp437 has 16 bytes for each character of code page 437 that glyph() can give,
// one for each row, the leftmost pixel in the highest bit. The shapes are GNU
// Unifont's: GPL version 2 or later, (c) Roman Czyborra, Paul Hardy and others.

use super::vga::{HEIGHT, WIDTH};
use crate::mm::paging::DIRECT_MAP;
use crate::multiboot::Framebuffer;

const GLYPH_WIDTH: usize = 8;
const GLYPH_HEIGHT: usize = 16;
static FONT: &[u8; 256 * GLYPH_HEIGHT] = include_bytes!("font.cp437");

/// The sixteen colours of the VGA.
const PALETTE: [u32; 16] = [
    0x000000, 0x0000AA, 0x00AA00, 0x00AAAA, 0xAA0000, 0xAA00AA, 0xAA5500, 0xAAAAAA, 0x555555,
    0x5555FF, 0x55FF55, 0x55FFFF, 0xFF5555, 0xFF55FF, 0xFFFF55, 0xFFFFFF,
];

/// How many pixels of the screen for each of a character: as many as fit.
pub fn scale(fb: &Framebuffer) -> usize {
    (fb.width / (WIDTH * GLYPH_WIDTH)).min(fb.height / (HEIGHT * GLYPH_HEIGHT))
}

fn colour(fb: &Framebuffer, index: u8) -> u32 {
    let [_, r, g, b] = PALETTE[index as usize & 15].to_be_bytes();
    (r as u32) << fb.red | (g as u32) << fb.green | (b as u32) << fb.blue
}

/// A row of pixels. Volatile: the effect is on the glass.
fn fill(fb: &Framebuffer, x: usize, y: usize, len: usize, pixel: u32) {
    assert!(x + len <= fb.width && y < fb.height);
    let row = (DIRECT_MAP + fb.base + (y * fb.pitch) as u64) as *mut u32;
    // SAFETY: inside the framebuffer, mapped by early_map() and then by paging.rs.
    (x..x + len).for_each(|x| unsafe { row.add(x).write_volatile(pixel) });
}

pub fn clear(fb: &Framebuffer) {
    (0..fb.height).for_each(|y| fill(fb, 0, y, fb.width, 0));
}

/// Draws a cell, as the VGA has it: character, then colours. The cursor is a line at
/// the bottom of it.
pub fn draw(fb: &Framebuffer, at: usize, cell: u16, cursor: bool) {
    let [c, attr] = cell.to_le_bytes();
    let (ink, paper) = (colour(fb, attr & 15), colour(fb, attr >> 4));
    let scale = scale(fb);
    let left = (fb.width - WIDTH * GLYPH_WIDTH * scale) / 2 + at % WIDTH * GLYPH_WIDTH * scale;
    let top = (fb.height - HEIGHT * GLYPH_HEIGHT * scale) / 2 + at / WIDTH * GLYPH_HEIGHT * scale;
    for y in 0..GLYPH_HEIGHT {
        let bits = if cursor && y >= 14 { 0xFF } else { FONT[c as usize * GLYPH_HEIGHT + y] };
        for line in 0..scale {
            for x in 0..GLYPH_WIDTH {
                let pixel = if bits & 0x80 >> x != 0 { ink } else { paper };
                fill(fb, left + x * scale, top + y * scale + line, scale, pixel);
            }
        }
    }
}

/// Is there something to see for this character?
pub fn has_glyph(c: u8) -> bool {
    FONT[c as usize * GLYPH_HEIGHT..][..GLYPH_HEIGHT].iter().any(|&row| row != 0)
}
