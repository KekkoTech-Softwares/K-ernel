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
use crate::lock::Lock;
use crate::mm::paging::phys_to_virt;

const HEADER: usize = 36;
const MAX_TABLE: usize = 4 << 20;

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

/// All the bytes add up to zero: the firmware's own seal.
fn sealed(b: &[u8]) -> bool {
    b.iter().fold(0u8, |sum, &x| sum.wrapping_add(x)) == 0
}

/// Physical memory below 4 GiB, all of it mapped.
fn physical(at: u64, len: usize) -> Option<&'static [u8]> {
    if at == 0 || at.checked_add(len as u64)? > super::ALWAYS_MAPPED {
        return None;
    }
    let start = phys_to_virt(at, len as u64)?;
    // SAFETY: mapped, per the check above. It belongs to the firmware, and the PMM
    // does not hand it out: the memory map says it is not free.
    Some(unsafe { core::slice::from_raw_parts(start, len) })
}

fn table(at: u64) -> Option<&'static [u8]> {
    let len = u32_at(physical(at, HEADER)?, 4)? as usize;
    if !(HEADER..=MAX_TABLE).contains(&len) {
        return None;
    }
    physical(at, len).filter(|t| sealed(t))
}

/// Where the list of all the tables is, and how many bytes its addresses take.
static LIST: Lock<Option<(u64, usize)>> = Lock::new(None);

/// The list, from the structure everything starts from. The new one if there is.
fn list(pointer: &[u8]) -> Option<(u64, usize)> {
    let old = pointer.get(..20).filter(|p| p.starts_with(b"RSD PTR ") && sealed(p))?;
    let new = (old[15] >= 2).then(|| pointer.get(..36)).flatten().filter(|p| sealed(p));
    match new.and_then(|p| u64_at(p, 24)) {
        Some(at) if at != 0 => Some((at, 8)),
        _ => Some((u32_at(old, 16)? as u64, 4)),
    }
}

/// `pointer`: as the bootloader found it.
pub fn init(pointer: &[u8]) {
    LIST.with(|l| *l = list(pointer));
}

fn tables() -> Option<impl Iterator<Item = &'static [u8]>> {
    let (at, width) = LIST.with(|l| *l)?;
    let entries = table(at)?[HEADER..].chunks_exact(width);
    Some(entries.filter_map(move |p| {
        table(if width == 8 { u64_at(p, 0)? } else { u32_at(p, 0)? as u64 })
    }))
}

/// A field that is a port, or the one that took its place, in a longer format: what
/// kind of address it is comes first, and 1 is a port.
fn port(fadt: &[u8], old: usize, new: usize) -> Option<u16> {
    let valid = |p: u64| u16::try_from(p).ok().filter(|&p| p != 0);
    let old = valid(u32_at(fadt, old)? as u64);
    old.or_else(|| valid(u64_at(fadt, new + 4).filter(|_| fadt[new] == 1)?))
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
    let fadt = tables()?.find(|t| t.starts_with(b"FACP"))?;
    let dsdt = u64_at(fadt, 140).filter(|&at| at != 0).or(u32_at(fadt, 40).map(u64::from))?;
    let (a, b) = off_values(table(dsdt).filter(|t| t.starts_with(b"DSDT"))?)?;
    let control = port(fadt, 64, 172)?;

    // SAFETY: the ports the firmware names for this, in the sequence of the ACPI
    // specification; nothing is expected to work afterwards.
    unsafe {
        // Bit 0: the hardware listens to us and not to the firmware. If not, ask.
        if inw(control) & 1 == 0
            && let Some(smi) = u16::try_from(u32_at(fadt, 48)?).ok().filter(|&p| p != 0)
        {
            outb(smi, *fadt.get(52)?);
            (0..1_000_000).find(|_| {
                inb(0x80); // takes a microsecond
                inw(control) & 1 != 0
            })?;
        }
        let sleep = |port, kind: u16| outw(port, inw(port) & !(7 << 10) | kind << 10 | 1 << 13);
        sleep(control, a);
        if let Some(control) = port(fadt, 68, 184) {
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
    kcheck!(tables().is_none_or(|t| t.count() > 0));

    // The old format, then the new one. Each part has a byte that makes its sum zero.
    let mut p = *b"RSD PTR \0KERNEL\0\x00\x10\x20\0\x24\0\0\0\x00\x40\0\0\0\0\0\0\0\0\0\0";
    let seal = |p: &mut [u8], len: usize, at: usize| {
        p[at] = 0;
        p[at] = p[..len].iter().fold(0u8, |sum, &x| sum.wrapping_sub(x));
    };
    seal(&mut p, 20, 8);
    kcheck!(list(&p) == Some((0x201000, 4)) && list(&p[..20]) == Some((0x201000, 4)));
    p[15] = 2;
    seal(&mut p, 20, 8);
    seal(&mut p, 36, 32);
    kcheck!(list(&p) == Some((0x4000, 8)));
    p[33] = 1; // only the new part is wrong
    kcheck!(list(&p) == Some((0x201000, 4)));
    p[9] = b'k';
    kcheck!(list(&p).is_none() && list(&p[..19]).is_none());

    let mut f = [0u8; 200];
    kcheck!(port(&f, 64, 172).is_none());
    f[172] = 1;
    f[176..178].copy_from_slice(&[0x04, 0x18]);
    kcheck!(port(&f, 64, 172) == Some(0x1804) && port(&f[..180], 64, 172).is_none());
    f[172] = 0; // memory, not a port
    kcheck!(port(&f, 64, 172).is_none());
    f[64..66].copy_from_slice(&[0x04, 0x06]);
    kcheck!(port(&f, 64, 172) == Some(0x604));
}
