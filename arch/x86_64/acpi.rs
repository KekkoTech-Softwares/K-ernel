// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// acpi.rs — how to turn a PC off, out of the tables of its firmware.
//
// They are untrusted input: every offset is checked, and what does not hold together
// is as good as absent.
// ponytail: one value read out of the DSDT by looking for its name, instead of an
// interpreter for the language it is written in. It is what every machine we know of
// makes possible; the interpreter comes when something else needs it.

use super::io::{inb, inw, outb, outw};
use crate::ktest::kcheck;
use crate::mm::paging::phys_to_virt;

const HEADER: usize = 36;
const MAX_TABLE: usize = 4 << 20;

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

/// All the bytes add up to zero: the firmware's own seal.
fn sealed(b: &[u8]) -> bool {
    b.iter().fold(0u8, |sum, &x| sum.wrapping_add(x)) == 0
}

/// Physical memory below 4 GiB, all of it mapped.
fn physical(at: u32, len: usize) -> Option<&'static [u8]> {
    if at as u64 + len as u64 > super::ALWAYS_MAPPED {
        return None;
    }
    let start = phys_to_virt(at as u64, len as u64)?;
    // SAFETY: mapped, per the check above. It belongs to the firmware, and the PMM
    // does not hand it out: the memory map says it is not free.
    Some(unsafe { core::slice::from_raw_parts(start, len) })
}

fn table(at: u32) -> Option<&'static [u8]> {
    let len = u32_at(physical(at, HEADER)?, 4)? as usize;
    if !(HEADER..=MAX_TABLE).contains(&len) {
        return None;
    }
    physical(at, len).filter(|t| sealed(t))
}

/// The table all the others are reached from, in one of the two places it may be.
fn root() -> Option<&'static [u8]> {
    let bios_data = physical(0x40E, 2)?;
    let extended = u16::from_le_bytes([bios_data[0], bios_data[1]]) as u32 * 16;
    let areas = [physical(extended, 1024), physical(0xE_0000, 0x2_0000)];
    let pointer = areas.into_iter().flatten().flat_map(|area| area.chunks_exact(16).enumerate().filter_map(
        move |(i, chunk)| chunk.starts_with(b"RSD PTR ").then(|| area.get(i * 16..i * 16 + 20)).flatten(),
    )).find(|p| sealed(p))?;
    // ponytail: the 32-bit list. UEFI may leave only the other one, at offset 24.
    table(u32_at(pointer, 16)?)
}

/// What to write in the two sleep control registers to turn everything off: the
/// first two numbers of the package named _S5_.
fn off_values(dsdt: &[u8]) -> Option<(u16, u16)> {
    let number = |b: &[u8]| match *b {
        [0x0A, n, ..] => Some((n, 2)), // a prefix, then a byte
        [n @ 0..=1, ..] => Some((n, 1)), // these two have a code each
        _ => None,
    };
    (0..dsdt.len()).find_map(|at| {
        // Defined here, not just mentioned, and followed by a package.
        let rest = dsdt[at..].strip_prefix(b"\x08")?;
        let rest = rest.strip_prefix(b"\\").unwrap_or(rest).strip_prefix(b"_S5_\x12")?;
        // Its length, in one to four bytes, then how many there are.
        let rest = rest.get((rest.first()? >> 6) as usize + 2..)?;
        let (a, used) = number(rest)?;
        let (b, _) = number(&rest[used..])?;
        // Three bits each, in the register.
        (a < 8 && b < 8).then_some((a as u16, b as u16))
    })
}

/// Turns the machine off. Returns if it does not say how.
pub fn power_off() -> Option<()> {
    let root = root()?;
    let tables = root[HEADER..].chunks_exact(4).filter_map(|p| table(u32_at(p, 0)?));
    let fadt = tables.into_iter().find(|t| t.starts_with(b"FACP"))?;
    let port = |at| u16::try_from(u32_at(fadt, at)?).ok().filter(|&p| p != 0);
    let (a, b) = off_values(table(u32_at(fadt, 40)?).filter(|t| t.starts_with(b"DSDT"))?)?;
    let control = port(64)?;

    // SAFETY: the ports the firmware names for this, in the sequence of the ACPI
    // specification; nothing is expected to work afterwards.
    unsafe {
        // Bit 0: the hardware listens to us and not to the firmware. If not, ask.
        if inw(control) & 1 == 0
            && let Some(smi) = port(48)
        {
            outb(smi, *fadt.get(52)?);
            (0..1_000_000).find(|_| {
                inb(0x80); // takes a microsecond
                inw(control) & 1 != 0
            })?;
        }
        let sleep = |port, kind: u16| outw(port, inw(port) & !(7 << 10) | kind << 10 | 1 << 13);
        sleep(control, a);
        if let Some(control) = port(68) {
            sleep(control, b);
        }
        (0..1_000_000).for_each(|_| {
            inb(0x80);
        });
    }
    None
}

pub fn test() {
    kcheck!(off_values(b"..\x08_S5_\x12\x06\x04\x0A\x05\x0A\x07\x00\x00") == Some((5, 7)));
    kcheck!(off_values(b"\x08\\_S5_\x12\x06\x04\x00\x01\x00\x00") == Some((0, 1)));
    kcheck!(off_values(b"\x08_S5_\x12\x46\x00\x04\x01\x0A\x02") == Some((1, 2))); // longer length
    // Not a definition, not a package, too big, and cut anywhere.
    kcheck!(off_values(b"._S5_\x12\x06\x04\x0A\x05\x0A\x05").is_none());
    kcheck!(off_values(b"\x08_S5_\x0A\x06\x04\x0A\x05\x0A\x05").is_none());
    kcheck!(off_values(b"\x08_S5_\x12\x06\x04\x0A\x08\x0A\x05").is_none());
    let whole = b"\x08_S5_\x12\x06\x04\x0A\x05\x0A\x05";
    kcheck!((0..whole.len()).all(|cut| off_values(&whole[..cut]).is_none()));
    // Whatever machine this is, looking does no harm.
    kcheck!(root().is_none_or(|t| t.len() >= 36));
}
