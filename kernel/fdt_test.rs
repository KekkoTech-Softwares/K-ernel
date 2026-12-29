// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// fdt_test.rs — boot self tests for the device tree parser, on a tree built by
// hand and then broken in every way we could think of.

use crate::fdt::{self, Fdt};
use crate::ktest::kcheck;
use crate::mm::Region;

struct Blob {
    bytes: [u8; 1024],
    len: usize,
}

impl Blob {
    fn put(&mut self, bytes: &[u8]) {
        self.bytes[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len = (self.len + bytes.len()).next_multiple_of(4);
    }

    fn word(&mut self, value: u32) {
        self.put(&value.to_be_bytes());
    }

    fn begin(&mut self, name: &[u8]) {
        self.word(1);
        self.put(name);
    }

    fn property(&mut self, key: u32, value: &[u8]) {
        self.word(3);
        self.word(value.len() as u32);
        self.word(key);
        self.put(value);
    }
}

const STRINGS: &[u8] = b"reg\0compatible\0status\0#address-cells\0#size-cells\0interrupts\0method\0ranges\0";
const REG: u32 = 0;
const COMPATIBLE: u32 = 4;
const STATUS: u32 = 15;
const ADDRESS_CELLS: u32 = 22;
const SIZE_CELLS: u32 = 37;
const INTERRUPTS: u32 = 49;
const METHOD: u32 = 60;
const RANGES: u32 = 67;
const STRUCTURE: usize = 40 + 32;

fn words<const N: usize>(values: [u32; N]) -> [[u8; 4]; N] {
    values.map(u32::to_be_bytes)
}

fn tree() -> Blob {
    let mut b = Blob { bytes: [0; 1024], len: 40 };
    // One reservation, then the pair of zeroes.
    b.put(&0x9000u64.to_be_bytes());
    b.put(&0x1000u64.to_be_bytes());
    b.put(&[0; 16]);

    b.begin(b"\0");
    b.property(ADDRESS_CELLS, &2u32.to_be_bytes());
    b.property(SIZE_CELLS, &1u32.to_be_bytes());
    b.begin(b"memory@1000\0");
    b.property(REG, words([1, 0x1000, 0x8000, 0, 0x2000, 0x3000]).as_flattened());
    b.word(2);
    b.begin(b"memory@66\0"); // not ours to use
    b.property(REG, words([0, 0x66000, 0x1000]).as_flattened());
    b.property(STATUS, b"disabled\0");
    b.word(2);
    b.begin(b"reserved-memory\0");
    b.property(ADDRESS_CELLS, &1u32.to_be_bytes());
    b.property(SIZE_CELLS, &1u32.to_be_bytes());
    b.begin(b"firmware\0");
    b.property(REG, words([0x2000, 0x800]).as_flattened());
    b.word(2);
    b.word(2);
    b.word(4); // a NOP
    b.begin(b"uart@7000\0");
    b.property(COMPATIBLE, b"arm,pl011\0arm,primecell\0");
    b.property(REG, words([0, 0x7000, 0x100]).as_flattened());
    b.property(METHOD, b"hvc\0");
    // As a PCI host: ports, a place that moves, and the good one.
    let ranges = [
        [0x0100_0000, 0, 0x3000, 0, 0x3000, 0, 0x1000],
        [0x0200_0000, 0, 0, 0, 0x5000_0000, 0, 0x1000],
        [0x0200_0000, 0, 0x6000_0000, 0, 0x6000_0000, 0, 0x2000],
    ];
    b.property(RANGES, ranges.map(words).as_flattened().as_flattened());
    b.property(INTERRUPTS, words([0, 5, 4]).as_flattened());
    b.word(2);
    b.word(2);
    b.word(9);

    let structure = b.len - STRUCTURE;
    let strings = b.len;
    b.put(STRINGS);
    let total = b.len;
    let header = [
        0xD00D_FEED,
        total as u32,
        STRUCTURE as u32,
        strings as u32,
        40,
        17,
        16,
        0,
        STRINGS.len() as u32,
        structure as u32,
    ];
    b.bytes[..40].copy_from_slice(words(header).as_flattened());
    b
}

pub fn run() {
    let b = tree();
    let len = b.len;
    let fdt = Fdt::new(&b.bytes[..len]);
    kcheck!(fdt.is_some());
    let Some(fdt) = fdt else { return };

    let region = |base, len, available| Some(Ok(Region { base, len, available }));
    let mut map = fdt.regions();
    kcheck!(map.next() == region(0x9000, 0x1000, false));
    kcheck!(map.next() == region(0x1_0000_1000, 0x8000, true));
    kcheck!(map.next() == region(0x2000, 0x3000, true));
    kcheck!(map.next() == region(0x2000, 0x800, false)); // with cells of its own
    kcheck!(map.next().is_none());

    let uart = |name| fdt.device(name).and_then(|n| n.regs().next());
    kcheck!(uart("arm,pl011") == Some(Ok(0x7000..0x7100)));
    kcheck!(uart("arm,primecell") == Some(Ok(0x7000..0x7100)));
    kcheck!(uart("arm,pl01").is_none());
    kcheck!(fdt.device("arm,pl011").and_then(|n| n.gic_interrupt()) == Some(37));
    kcheck!(fdt.device("arm,pl011").and_then(|n| n.method()) == Some(b"hvc"));
    let window = fdt.device("arm,pl011").and_then(|n| n.pci_window());
    kcheck!(window == Some(0x6000_0000..0x6000_2000));
    let interrupt = |kind, n| {
        let bytes = words([kind, n, 4]);
        fdt::gic_interrupt(bytes.as_flattened())
    };
    kcheck!(interrupt(0, 0) == Some(32) && interrupt(0, 987) == Some(1019));
    kcheck!(interrupt(0, 988).is_none() && interrupt(0, u32::MAX).is_none());
    kcheck!(interrupt(1, 11) == Some(27) && interrupt(1, 15) == Some(31));
    kcheck!(interrupt(1, 16).is_none() && interrupt(2, 0).is_none());
    kcheck!(fdt::gic_interrupt(&[0; 7]).is_none());

    let strings = len - STRINGS.len().next_multiple_of(4);
    // Cut anywhere, it is refused or reports an error: it never looks whole.
    let whole = (STRUCTURE..strings).step_by(4).filter(|&cut| {
        let mut b = tree();
        b.bytes[36..40].copy_from_slice(&((cut - STRUCTURE) as u32).to_be_bytes());
        Fdt::new(&b.bytes[..len]).is_some_and(|f| f.regions().all(|r| r.is_ok()))
    });
    kcheck!(whole.count() == 0);
    kcheck!((0..strings + STRINGS.len()).all(|cut| Fdt::new(&b.bytes[..cut]).is_none()));

    // Any word turned into garbage: the answer does not matter, coming back does.
    let mut b = tree();
    let mut steps = 0;
    for at in (0..len).step_by(4) {
        for garbage in [0, 1, 3, u32::MAX, 0x7FFF_FFFF] {
            let before: [u8; 4] = [b.bytes[at], b.bytes[at + 1], b.bytes[at + 2], b.bytes[at + 3]];
            b.bytes[at..at + 4].copy_from_slice(&garbage.to_be_bytes());
            if let Some(f) = Fdt::new(&b.bytes[..len]) {
                steps += f.regions().count() + f.nodes().count();
            }
            b.bytes[at..at + 4].copy_from_slice(&before);
        }
    }
    kcheck!(steps > 0);
}
