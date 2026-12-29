// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// volume.rs — the parts a disk is divided into, and the letters of those we can read.
//
// Each drive stands by itself, with its own letter: there is no single tree with
// everything in it. C: is for the system, and stays free until there is one on a disk.
//
// The tables come from the disk: untrusted input. A part that goes past the end, or a
// table whose checksum is wrong, is as good as absent.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::ops::Range;

use crate::disk::{self, Disk, Error};
use crate::exfat::{self, ExFat};
use crate::fat::{self, Fat};
use crate::files::Files;
use crate::ktest::kcheck;
use crate::lock::Lock;
use crate::ntfs::{self, Ntfs};

/// A piece of a disk.
#[derive(Clone)]
pub struct Volume {
    pub disk: Arc<Disk>,
    sectors: Range<u64>,
}

pub struct Drive {
    pub letter: char,
    pub files: Box<dyn Files>,
}

static DRIVES: Lock<Vec<Arc<Drive>>> = Lock::new(Vec::new());

impl Volume {
    pub fn whole(disk: Arc<Disk>) -> Self {
        let sectors = 0..disk.identity.sectors;
        Volume { disk, sectors }
    }

    pub fn bytes(&self) -> u64 {
        (self.sectors.end - self.sectors.start) * self.disk.identity.sector as u64
    }

    /// `at` and the length are in bytes, and have to be whole sectors.
    pub fn read(&self, at: u64, into: &mut [u8]) -> Result<(), Error> {
        let size = self.disk.identity.sector as u64;
        let end = at.checked_add(into.len() as u64).ok_or(Error::BadRange)?;
        if !at.is_multiple_of(size) || end > self.bytes() {
            return Err(Error::BadRange);
        }
        self.disk.read(self.sectors.start + at / size, into)
    }
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

/// The checksum of GPT, and of half the world.
fn crc32(bytes: impl Iterator<Item = u8>) -> u32 {
    !bytes.fold(u32::MAX, |crc, byte| {
        (0..8).fold(crc ^ byte as u32, |c, _| c >> 1 ^ if c & 1 != 0 { 0xEDB8_8320 } else { 0 })
    })
}

/// The old table: four places at the end of the first sector. None: it is not there, or
/// it only says that the new one is.
// ponytail: not the ones chained inside an extended partition, until a disk has some.
fn mbr(sector: &[u8]) -> Option<Vec<Range<u64>>> {
    if sector.get(510..512)? != [0x55, 0xAA] {
        return None;
    }
    let entries = sector[446..510].as_chunks::<16>().0;
    // The other thing that ends like this is the first sector of a volume, with code in
    // here: the first byte of each place tells them apart.
    if entries.iter().any(|e| e[4] == 0xEE || e[0] & 0x7F != 0) {
        return None;
    }
    let range = |e: &[u8; 16]| {
        let start = u32_at(e, 8)? as u64;
        (e[4] != 0).then_some(start..start + u32_at(e, 12)? as u64)
    };
    Some(entries.iter().filter_map(range).collect())
}

/// Does the first sector say that the new table is in use? What is left of one, on a disk
/// that has since been given another use, does not count.
fn has_gpt(sector: &[u8]) -> bool {
    sector[510..512] == [0x55, 0xAA] && (446..510).step_by(16).any(|at| sector[at + 4] == 0xEE)
}

/// The new table, from the header in sector `at`.
fn gpt(disk: &Disk, at: u64) -> Option<Vec<Range<u64>>> {
    const MOST: usize = 64 << 10; // four times what everybody uses
    let size = disk.identity.sector;
    let mut header = vec![0; size];
    disk.read(at, &mut header).ok()?;
    let len = u32_at(&header, 12)? as usize;
    if !header.starts_with(b"EFI PART") || !(92..=size).contains(&len) || u64_at(&header, 24)? != at {
        return None;
    }
    // Its own checksum counts as zero.
    let sum = header[..len].iter().enumerate();
    if crc32(sum.map(|(i, &b)| if (16..20).contains(&i) { 0 } else { b })) != u32_at(&header, 16)? {
        return None;
    }
    let (count, each) = (u32_at(&header, 80)? as usize, u32_at(&header, 84)? as usize);
    let bytes = count.checked_mul(each).filter(|&b| each >= 128 && (1..=MOST).contains(&b))?;
    let mut table = vec![0; bytes.next_multiple_of(size)];
    disk.read(u64_at(&header, 72)?, &mut table).ok()?;
    table.truncate(bytes);
    if crc32(table.iter().copied()) != u32_at(&header, 88)? {
        return None;
    }
    let range = |e: &[u8]| {
        let used = e[..16].iter().any(|&b| b != 0);
        let end = u64_at(e, 40)?.checked_add(1)?;
        used.then_some(u64_at(e, 32)?..end)
    };
    Some(table.chunks_exact(each).filter_map(range).collect())
}

/// What to look for files in.
fn volumes(disk: &Arc<Disk>) -> Vec<Volume> {
    let whole = Volume::whole(disk.clone());
    let last = disk.identity.sectors - 1;
    let mut first = vec![0; disk.identity.sector];
    if disk.read(0, &mut first).is_err() {
        return Vec::new();
    }
    let found = match has_gpt(&first) {
        true => gpt(disk, 1).or_else(|| gpt(disk, last)),
        false => mbr(&first),
    };
    let valid = |r: &Range<u64>| 0 < r.start && r.start < r.end && r.end <= last + 1;
    let found = found.unwrap_or_default().into_iter().filter(valid).take(32);
    let found: Vec<_> = found.map(|sectors| Volume { disk: disk.clone(), sectors }).collect();
    // The table comes first: what was on the disk before it can still look like a volume.
    if found.is_empty() { vec![whole] } else { found }
}

/// The files in there, if it is in a format that we know.
fn open(volume: Volume) -> Option<Box<dyn Files>> {
    let fat = Fat::open(volume.clone()).map(|f| Box::new(f) as Box<dyn Files>);
    let exfat = || ExFat::open(volume.clone()).map(|f| Box::new(f) as Box<dyn Files>);
    fat.or_else(exfat).or_else(|| Some(Box::new(Ntfs::open(volume)?)))
}

/// Gives the letters. Once, after the disks.
pub fn init() {
    disk::list().iter().for_each(attach);
}

/// Gives a letter to each volume of a disk: the first that nobody has.
pub fn attach(disk: &Arc<Disk>) {
    for files in volumes(disk).into_iter().filter_map(open) {
        DRIVES.with(|d| {
            if let Some(letter) = ('D'..='Z').find(|&l| d.iter().all(|x| x.letter != l)) {
                d.push(Arc::new(Drive { letter, files }));
                d.sort_by_key(|x| x.letter);
            }
        });
    }
}

/// The disk is gone, and its drives with it.
pub fn detach(disk: &Arc<Disk>) {
    let gone = |x: &mut Arc<Drive>| Arc::ptr_eq(&x.files.volume().disk, disk);
    let _old: Vec<_> = DRIVES.with(|d| d.extract_if(.., gone).collect());
}

pub fn list() -> Vec<Arc<Drive>> {
    DRIVES.with(|d| d.clone())
}

pub fn find(letter: char) -> Option<Arc<Drive>> {
    list().into_iter().find(|d| d.letter == letter.to_ascii_uppercase())
}

pub fn test() {
    kcheck!(crc32(b"123456789".iter().copied()) == 0xCBF4_3926);

    let mut b = vec![0u8; 512];
    kcheck!(mbr(&b).is_none());
    b[510..].copy_from_slice(&[0x55, 0xAA]);
    b[450] = 0x0C;
    b[454..462].copy_from_slice(&[0, 8, 0, 0, 0, 1, 0, 0]);
    b[498] = 0x83;
    b[502..510].fill(0xFF);
    kcheck!(mbr(&b).is_some_and(|m| m == [2048..2304, 0xFFFF_FFFF..0x1_FFFF_FFFE]));
    b[466] = 0xEE;
    kcheck!(mbr(&b).is_none() && mbr(&b[..100]).is_none());
    b[466] = 0;
    b[446] = 0x80;
    kcheck!(mbr(&b).is_some());
    b[446] = 0x81;
    kcheck!(mbr(&b).is_none());

    // 64 sectors: the header in 1, the table in 2, with one part that is good, one that
    // is not used and one that goes too far.
    let mut b = vec![0u8; 64 * 512];
    b[510..512].copy_from_slice(&[0x55, 0xAA]);
    b[450] = 0xEE;
    for (i, start, end) in [(0, 8u64, 9u64), (2, 60, 64)] {
        let e = &mut b[1024 + i * 128..][..128];
        e[0] = 1;
        e[32..40].copy_from_slice(&start.to_le_bytes());
        e[40..48].copy_from_slice(&end.to_le_bytes());
    }
    let sum = crc32(b[1024..1536].iter().copied());
    let h = &mut b[512..604];
    h[..8].copy_from_slice(b"EFI PART");
    for (at, value) in [(12, 92), (24, 1), (72, 2), (80, 4), (84, 128), (88, sum)] {
        h[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    let sum = crc32(h.iter().copied());
    h[16..20].copy_from_slice(&sum.to_le_bytes());
    let parts = |b: &[u8]| -> Vec<_> {
        let found = volumes(&disk::in_memory(b.to_vec()));
        found.into_iter().map(|v| v.sectors).collect()
    };
    kcheck!(parts(&b) == [8..10]);
    // Any byte of either changed, and there is nothing to trust.
    kcheck!((512..604).chain(1024..1536).step_by(5).all(|at| {
        let mut b = b.clone();
        b[at] ^= 0x10;
        parts(&b) == [0..64]
    }));
    // Only the copy at the end is good.
    let mut copy = b.clone();
    copy.copy_within(512..1024, 63 * 512);
    copy.copy_within(1024..1536, 40 * 512);
    copy[512..1536].fill(0);
    let h = &mut copy[63 * 512..][..92];
    (h[24], h[72]) = (63, 40);
    h[16..20].fill(0);
    let sum = crc32(h.iter().copied());
    h[16..20].copy_from_slice(&sum.to_le_bytes());
    kcheck!(parts(&copy) == [8..10]);

    // The same copy, left at the end of a disk that has become a single volume.
    copy[..20 * 512].copy_from_slice(&fat::image());
    copy[446..510].fill(b'A');
    kcheck!(parts(&copy) == [0..64]);

    let format = |b| open(Volume::whole(disk::in_memory(b))).map(|f| f.format());
    kcheck!(format(fat::image()) == Some("FAT32") && format(exfat::image()) == Some("exFAT"));
    kcheck!(format(ntfs::image()) == Some("NTFS"));

    // A volume that takes the whole disk, and then a table written over what was there.
    let mut b2 = fat::image();
    kcheck!(parts(&b2) == [0..20]);
    b2[450] = 0x0C;
    b2[454] = 4;
    b2[458] = 8;
    kcheck!(parts(&b2) == [4..12]);

    let v = Volume { disk: disk::in_memory(b), sectors: 8..10 };
    let mut s = [0; 512];
    kcheck!(v.bytes() == 1024 && v.read(512, &mut s).is_ok());
    kcheck!([1024, 100, u64::MAX - 511].iter().all(|&at| v.read(at, &mut s) == Err(Error::BadRange)));
}
