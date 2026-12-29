// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// fdt.rs — the flattened device tree, read as untrusted input.
//
// Machines with no firmware tables of their own (ARM boards, RISC-V) hand the
// kernel this blob: which RAM there is, which devices, and where. Big endian.

use core::ops::Range;

use crate::mm::Region;

const MAGIC: u32 = 0xD00D_FEED;
const HEADER: usize = 40;
/// The boot protocol allows no more.
const MAX_SIZE: usize = 2 << 20;

const BEGIN_NODE: u32 = 1;
const END_NODE: u32 = 2;
const PROPERTY: u32 = 3;
const NOP: u32 = 4;
const END: u32 = 9;

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*b.get(at..)?.first_chunk()?))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(*b.get(at..)?.first_chunk()?))
}

/// The bytes before the first zero, which has to be there.
fn c_string(b: &[u8]) -> Option<&[u8]> {
    b.split_at_checked(b.iter().position(|&c| c == 0)?).map(|(s, _)| s)
}

#[derive(Clone, Copy)]
pub struct Fdt<'a> {
    reservations: &'a [u8],
    structure: &'a [u8],
    strings: &'a [u8],
}

impl<'a> Fdt<'a> {
    pub fn new(b: &'a [u8]) -> Option<Self> {
        if u32_at(b, 0)? != MAGIC {
            return None;
        }
        let part = |offset: usize, size: usize| {
            let start = u32_at(b, offset)? as usize;
            b.get(start..start.checked_add(u32_at(b, size)? as usize)?)
        };
        Some(Fdt {
            structure: part(8, 36)?,
            strings: part(12, 32)?,
            reservations: b.get(u32_at(b, 16)? as usize..)?,
        })
    }

    /// From the address the bootloader gave, already mapped at `at`.
    ///
    /// # Safety
    /// `at` points to a device tree, which must not change while it is in use.
    /// Its size is read from its own header: 2 MiB from `at` must be mapped.
    pub unsafe fn from_ptr(at: *const u8) -> Option<(Fdt<'static>, usize)> {
        // SAFETY: the header first, then as much as it says, within limits.
        unsafe {
            let header = core::slice::from_raw_parts(at, HEADER);
            let size = u32_at(header, 4)? as usize;
            if u32_at(header, 0)? != MAGIC || !(HEADER..=MAX_SIZE).contains(&size) {
                return None;
            }
            Some((Fdt::new(core::slice::from_raw_parts(at, size))?, size))
        }
    }

    pub fn nodes(&self) -> Nodes<'a> {
        Nodes { fdt: *self, at: 0, depth: 0, cells: [(0, 0); 3], section: b"", done: false }
    }

    /// The first device compatible with `name`.
    // ponytail: children of the root only. A device behind a bus with address
    // translation needs `ranges`; no machine we run on has one we use.
    pub fn device(&self, name: &str) -> Option<Node<'a>> {
        self.nodes()
            .map_while(Result::ok)
            .find(|n| {
                n.depth == 2
                    && !n.disabled
                    && n.compatible.split(|&c| c == 0).any(|c| c == name.as_bytes())
            })
    }

    /// The memory map: what is RAM, and what the firmware wants left alone.
    /// Yields `Err` once, then stops, where the tree does not hold together.
    pub fn regions(&self) -> impl Iterator<Item = Result<Region, ()>> + Clone + use<'a> {
        let reservations = Reservations(Some(self.reservations));
        let nodes = self.nodes().flat_map(|node| {
            let (error, regs, available) = match node {
                Err(()) => (Some(Err(())), Regs::NONE, false),
                Ok(n) if n.is_memory() => (None, n.regs(), true),
                Ok(n) if n.depth == 3 && n.section == b"reserved-memory" => (None, n.regs(), false),
                Ok(_) => (None, Regs::NONE, false),
            };
            error.into_iter().chain(regs.map(move |r| {
                r.map(|r| Region { base: r.start, len: r.end - r.start, available })
            }))
        });
        reservations.chain(nodes)
    }
}

/// The older of the two lists of reserved memory: pairs, ended by a pair of
/// zeroes. None once it is over.
#[derive(Clone)]
struct Reservations<'a>(Option<&'a [u8]>);

impl Iterator for Reservations<'_> {
    type Item = Result<Region, ()>;

    fn next(&mut self) -> Option<Self::Item> {
        let bytes = self.0.take()?;
        match (u64_at(bytes, 0), u64_at(bytes, 8)) {
            (Some(0), Some(0)) => None,
            (Some(base), Some(len)) => {
                self.0 = Some(&bytes[16..]);
                Some(Ok(Region { base, len, available: false }))
            }
            _ => Some(Err(())),
        }
    }
}

/// A node and those of its properties that we read.
#[derive(Clone, Copy)]
pub struct Node<'a> {
    name: &'a [u8],
    /// 1 is the root.
    depth: usize,
    /// The child of the root this one is, or is under.
    section: &'a [u8],
    compatible: &'a [u8],
    reg: &'a [u8],
    interrupts: &'a [u8],
    method: &'a [u8],
    ranges: &'a [u8],
    disabled: bool,
    /// How many 32-bit cells make an address and a size, in `reg`.
    cells: (u32, u32),
}

impl<'a> Node<'a> {
    fn is_memory(&self) -> bool {
        self.depth == 2
            && !self.disabled
            && self.name.split(|&c| c == b'@').next() == Some(b"memory")
    }

    pub fn regs(&self) -> Regs<'a> {
        Regs { bytes: self.reg, cells: self.cells }
    }

    /// How to call the firmware.
    pub fn method(&self) -> Option<&'a [u8]> {
        c_string(self.method)
    }

    /// Of a PCI host: where in memory its devices can have their registers. Below 4 GiB,
    /// where all of them can, and where both sides call a place by the same address.
    pub fn pci_window(&self) -> Option<Range<u64>> {
        // What it is and an address for the devices, one for the CPU, and a size.
        self.ranges.chunks_exact(28).find_map(|r| {
            let (kind, inside) = (u32_at(r, 0)? >> 24 & 3, u64_at(r, 4)?);
            let (start, size) = (u64_at(r, 12)?, u64_at(r, 20)?);
            let end = start.checked_add(size)?;
            (kind == 2 && inside == start && start > 0 && end <= 1 << 32).then_some(start..end)
        })
    }

    pub fn gic_interrupt(&self) -> Option<u32> {
        gic_interrupt(self.interrupts)
    }
}

/// The first interrupt of an `interrupts` property, as a GIC numbers them: shared
/// lines start at 32, private ones at 16.
pub fn gic_interrupt(interrupts: &[u8]) -> Option<u32> {
    match (u32_at(interrupts, 0)?, u32_at(interrupts, 4)?) {
        (0, n @ 0..988) => Some(32 + n),
        (1, n @ 0..16) => Some(16 + n),
        _ => None,
    }
}

/// The ranges in a `reg` property.
#[derive(Clone)]
pub struct Regs<'a> {
    bytes: &'a [u8],
    cells: (u32, u32),
}

impl Regs<'_> {
    const NONE: Regs<'static> = Regs { bytes: &[], cells: (0, 0) };

    fn number(&mut self, cells: u32) -> Option<u64> {
        let (value, size) = match cells {
            1 => (u32_at(self.bytes, 0)? as u64, 4),
            2 => (u64_at(self.bytes, 0)?, 8),
            _ => return None,
        };
        self.bytes = &self.bytes[size..];
        Some(value)
    }

    fn range(&mut self) -> Option<Range<u64>> {
        let start = self.number(self.cells.0)?;
        Some(start..start.checked_add(self.number(self.cells.1)?)?)
    }
}

impl Iterator for Regs<'_> {
    type Item = Result<Range<u64>, ()>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.bytes.is_empty() {
            return None;
        }
        let range = self.range();
        if range.is_none() {
            self.bytes = &[];
        }
        Some(range.ok_or(()))
    }
}

/// Every node, parents first. Yields `Err` once, then stops, at the first thing
/// that makes no sense.
#[derive(Clone)]
pub struct Nodes<'a> {
    fdt: Fdt<'a>,
    at: usize,
    depth: usize,
    /// #address-cells and #size-cells, by depth. Deeper than this, nobody asks.
    cells: [(u32, u32); 3],
    section: &'a [u8],
    done: bool,
}

impl<'a> Nodes<'a> {
    fn token(&mut self) -> Option<u32> {
        let token = u32_at(self.fdt.structure, self.at)?;
        self.at += 4;
        Some(token)
    }

    /// `len` bytes, then on to the next multiple of four.
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(len)?;
        let bytes = self.fdt.structure.get(self.at..end)?;
        self.at = end.next_multiple_of(4);
        Some(bytes)
    }

    /// The name has just been announced; properties come before any child.
    fn node(&mut self) -> Option<Node<'a>> {
        let name = c_string(self.fdt.structure.get(self.at..)?)?;
        self.take(name.len() + 1)?;
        self.depth += 1;
        if self.depth == 2 {
            self.section = name;
        }
        let mut node = Node {
            name,
            depth: self.depth,
            section: self.section,
            compatible: b"",
            reg: b"",
            interrupts: b"",
            method: b"",
            ranges: b"",
            disabled: false,
            cells: self.cells.get(self.depth - 1).copied().unwrap_or((0, 0)),
        };
        let mut own = (2, 1); // what the specification says when they are missing
        loop {
            match u32_at(self.fdt.structure, self.at)? {
                PROPERTY => {
                    self.at += 4;
                    let len = self.token()? as usize;
                    let key = self.token()? as usize;
                    let key = c_string(self.fdt.strings.get(key..)?)?;
                    let value = self.take(len)?;
                    match key {
                        b"compatible" => node.compatible = value,
                        b"reg" => node.reg = value,
                        b"interrupts" => node.interrupts = value,
                        b"method" => node.method = value,
                        b"ranges" => node.ranges = value,
                        b"status" => node.disabled = !matches!(value, b"okay\0" | b"ok\0"),
                        b"#address-cells" => own.0 = u32_at(value, 0)?,
                        b"#size-cells" => own.1 = u32_at(value, 0)?,
                        _ => {}
                    }
                }
                NOP => self.at += 4,
                _ => break,
            }
        }
        if let Some(cells) = self.cells.get_mut(self.depth) {
            *cells = own;
        }
        Some(node)
    }

    /// Ok(None) is the end of the tree.
    fn advance(&mut self) -> Result<Option<Node<'a>>, ()> {
        loop {
            match self.token().ok_or(())? {
                BEGIN_NODE => return self.node().ok_or(()).map(Some),
                END_NODE => self.depth = self.depth.checked_sub(1).ok_or(())?,
                NOP => {}
                END if self.depth == 0 => return Ok(None),
                _ => return Err(()),
            }
        }
    }
}

impl<'a> Iterator for Nodes<'a> {
    type Item = Result<Node<'a>, ()>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let node = self.advance();
        self.done = !matches!(node, Ok(Some(_)));
        node.transpose()
    }
}
