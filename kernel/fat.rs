// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// fat.rs — files in FAT32, the format of USB sticks and of the partition UEFI starts from.
//
// Read only. Everything here comes from the disk, and none of it is trusted: a chain of
// clusters that leaves the volume or goes round in circles ends in an error.
// ponytail: FAT32 only. FAT12 and FAT16 are for volumes under half a gigabyte.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::disk;
use crate::files::{Entry, Error, Files, content, names, printable};
use crate::ktest::kcheck;
use crate::volume::Volume;

/// The clusters of a volume, and the table that says which comes after which.
pub struct Clusters {
    pub volume: Volume,
    /// Bytes in a sector of its own, which can be larger than those of the disk.
    pub sector: u64,
    /// Bytes in a cluster.
    pub size: u64,
    /// Where the table is, and the first cluster, in bytes.
    pub table: u64,
    pub data: u64,
    /// How many there are. They are numbered from 2.
    pub count: u32,
    /// The bits of the table that count. All ones, or nearly, is the end of a chain.
    pub mask: u32,
}

pub struct Fat {
    clusters: Clusters,
    root: u32,
}

pub fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

pub fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// The long name of a file comes before it, in pieces, the last one first.
struct LongName {
    units: Vec<u16>,
    /// The number of the piece that came last. 0: there is none.
    piece: u8,
    sum: u8,
}

impl LongName {
    const NONE: Self = LongName { units: Vec::new(), piece: 0, sum: 0 };

    fn add(&mut self, e: &[u8; 32]) {
        let number = e[0] & 0x1F;
        if e[0] & 0x40 != 0 && (1..=20).contains(&number) {
            *self = LongName { units: vec![0xFFFF; number as usize * 13], piece: number, sum: e[13] };
        } else if self.piece < 2 || number != self.piece - 1 || e[13] != self.sum {
            *self = Self::NONE;
            return;
        }
        self.piece = number;
        let places = (1..11).step_by(2).chain((14..26).step_by(2)).chain([28, 30]);
        let into = &mut self.units[(number as usize - 1) * 13..];
        into.iter_mut().zip(places).for_each(|(unit, at)| *unit = u16_at(e, at));
    }

    /// If it belongs to the file with this short name.
    fn finish(&self, short: &[u8]) -> Option<String> {
        let sum = short.iter().fold(0u8, |s, &b| s.rotate_right(1).wrapping_add(b));
        let units = self.units.split(|&u| u == 0).next().filter(|u| !u.is_empty())?;
        let name = char::decode_utf16(units.iter().copied());
        let name = name.map(|c| printable(c.unwrap_or(char::REPLACEMENT_CHARACTER)));
        (self.piece == 1 && sum == self.sum).then(|| name.collect())
    }
}

/// Eight characters and three, with a bit each that says they were lower case.
// ponytail: what is not ASCII depends on the country it was written in: a question mark.
// Such files nearly always have a long name too.
fn short_name(e: &[u8; 32]) -> String {
    let part = |bytes: &[u8], lower: bool| -> String {
        let one = |&b: &u8| match b {
            b'!'..=b'~' if lower => b.to_ascii_lowercase() as char,
            b' '..=b'~' => b as char,
            _ => '?',
        };
        bytes.iter().map(one).collect::<String>().trim_end().into()
    };
    let (name, kind) = (part(&e[..8], e[12] & 0x08 != 0), part(&e[8..11], e[12] & 0x10 != 0));
    if kind.is_empty() { name } else { name + "." + &kind }
}

impl Fat {
    /// None: it is something else, or it makes no sense.
    pub fn open(volume: Volume) -> Option<Self> {
        let own = volume.disk.identity.sector;
        let mut b = vec![0; own];
        volume.read(0, &mut b).ok()?;
        let sector = u16_at(&b, 11) as u64;
        let (per_cluster, reserved, tables) = (b[13], u16_at(&b, 14) as u64, b[16] as u64);
        let (total, table_len) = (u32_at(&b, 32) as u64, u32_at(&b, 36) as u64);
        let is_fat32 = matches!(b[0], 0xEB | 0xE9)
            && b[510..512] == [0x55, 0xAA]
            && u16_at(&b, 17) == 0 // these two are for the smaller kinds
            && u16_at(&b, 22) == 0
            && u16_at(&b, 42) == 0; // the version
        let sane = matches!(sector, 512 | 1024 | 2048 | 4096)
            && sector.is_multiple_of(own as u64)
            && per_cluster.is_power_of_two()
            && reserved > 0
            && matches!(tables, 1 | 2)
            && table_len > 0;
        if !is_fat32 || !sane || total * sector > volume.bytes() {
            return None;
        }
        // Two copies of the table, or only one that is kept up to date.
        let flags = u16_at(&b, 40);
        let copy = if flags & 0x80 != 0 { (flags & 0xF) as u64 } else { 0 };
        let data = reserved + tables * table_len;
        let count = total.checked_sub(data)? / per_cluster as u64;
        let count = count.min((table_len * sector / 4).saturating_sub(2)).min(0x0FFF_FFF5);
        let clusters = Clusters {
            volume,
            sector,
            size: sector * per_cluster as u64,
            table: (reserved + copy * table_len) * sector,
            data: data * sector,
            count: count as u32,
            mask: 0x0FFF_FFFF,
        };
        let root = u32_at(&b, 44);
        (copy < tables && clusters.has(root)).then_some(Fat { clusters, root })
    }
}

impl Clusters {
    pub fn has(&self, cluster: u32) -> bool {
        cluster >= 2 && cluster - 2 < self.count
    }

    /// Goes through the chain that starts there, a piece at a time, until `each` says
    /// that it is enough. `contiguous`: there is no chain, one comes after the other, and
    /// only `each` knows when it is over.
    pub fn follow(&self, first: u32, contiguous: bool, each: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), Error> {
        let mut piece = vec![0; self.size.min(disk::CHUNK as u64) as usize];
        let mut table = vec![0; self.sector as usize];
        let mut table_at = u64::MAX;
        let mut cluster = first;
        // One left behind, further and further on: to meet it again is to go in circles.
        let (mut steps, mut mark) = (0u32, 0);
        loop {
            if !self.has(cluster) {
                return Err(Error::Broken);
            }
            let start = self.data + (cluster as u64 - 2) * self.size;
            for at in (start..start + self.size).step_by(piece.len()) {
                self.volume.read(at, &mut piece)?;
                if !each(&piece) {
                    return Ok(());
                }
            }
            if contiguous {
                cluster += 1; // has() stops it long before it overflows
                continue;
            }
            let entry = cluster as u64 * 4;
            let at = self.table + entry / self.sector * self.sector;
            if at != table_at {
                self.volume.read(at, &mut table)?;
                table_at = at;
            }
            cluster = u32_at(&table, (entry % self.sector) as usize) & self.mask;
            if cluster >= self.mask & !7 {
                return Ok(());
            }
            if cluster == mark || cluster == first {
                return Err(Error::Broken);
            }
            steps += 1;
            if steps.is_power_of_two() {
                mark = cluster;
            }
        }
    }

    /// A file, whose chain has to be as long as it says.
    pub fn content(&self, file: &Entry, each: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), Error> {
        let (mut left, mut written) = (file.size, file.written);
        if left == 0 {
            return Ok(()); // it has no clusters at all
        }
        if left > self.count as u64 * self.size {
            return Err(Error::Broken);
        }
        let mut enough = false;
        self.follow(file.first as u32, file.contiguous, &mut |piece| {
            let piece = &piece[..left.min(piece.len() as u64) as usize];
            left -= piece.len() as u64;
            let (good, stale) = piece.split_at(written.min(piece.len() as u64) as usize);
            written -= good.len() as u64;
            enough = !good.is_empty() && !each(good)
                || !stale.is_empty() && !each(&vec![0; stale.len()]);
            !enough && left > 0
        })?;
        // The chain was over before the file.
        if enough || left == 0 { Ok(()) } else { Err(Error::Broken) }
    }
}

impl Files for Fat {
    fn format(&self) -> &'static str {
        "FAT32"
    }

    fn volume(&self) -> &Volume {
        &self.clusters.volume
    }

    fn root(&self) -> Entry {
        Entry { is_directory: true, first: self.root as u64, ..Entry::default() }
    }

    fn content(&self, file: &Entry, each: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), Error> {
        self.clusters.content(file, each)
    }

    fn entries(&self, directory: &Entry, each: &mut dyn FnMut(Entry) -> bool) -> Result<(), Error> {
        let mut left = 2 << 20; // no directory can be larger
        let mut in_circles = false;
        let mut long = LongName::NONE;
        self.clusters.follow(directory.first as u32, false, &mut |piece| {
            in_circles = left == 0;
            left -= piece.len().min(left);
            for e in piece.as_chunks::<32>().0 {
                match (e[0], e[11]) {
                    (0, _) => return false,
                    (0xE5, _) => long = LongName::NONE,
                    (_, 0x0F) => long.add(e),
                    (first, kind) => {
                        let long = core::mem::replace(&mut long, LongName::NONE);
                        // Not the label, and not itself or the one above.
                        if kind & 0x08 != 0 || first == b'.' {
                            continue;
                        }
                        let short = short_name(e);
                        let entry = Entry {
                            name: long.finish(&e[..11]).unwrap_or_else(|| short.clone()),
                            short,
                            is_directory: kind & 0x10 != 0,
                            size: u32_at(e, 28) as u64,
                            written: u32_at(e, 28) as u64,
                            contiguous: false,
                            first: (u16_at(e, 20) as u64) << 16 | u16_at(e, 26) as u64,
                        };
                        if !each(entry) {
                            return false;
                        }
                    }
                }
            }
            !in_circles
        })?;
        if in_circles { Err(Error::Broken) } else { Ok(()) }
    }

}

/// 20 sectors: the header, one table, then the clusters, of a sector each.
pub fn image() -> Vec<u8> {
    let mut b = vec![0u8; 20 * 512];
    b[0] = 0xEB;
    b[11..17].copy_from_slice(&[0, 2, 1, 1, 0, 1]);
    b[32] = 20;
    b[36] = 1;
    b[44] = 2;
    b[510..512].copy_from_slice(&[0x55, 0xAA]);
    // The root in 2, a file in 3 and 5, a directory in 4.
    for (cluster, next) in [(2, 0x0FFF_FFFFu32), (3, 0xF000_0005), (4, 0x0FFF_FFF8), (5, 0x0FFF_FFFF)] {
        b[512 + cluster * 4..][..4].copy_from_slice(&next.to_le_bytes());
    }
    let mut put = |at: usize, name: &[u8; 11], kind, case, first, size: u16| {
        let e = &mut b[at..at + 32];
        e[..11].copy_from_slice(name);
        (e[11], e[12], e[26]) = (kind, case, first);
        e[28..30].copy_from_slice(&size.to_le_bytes());
    };
    put(1024, b"K-ERNEL    ", 0x08, 0, 0, 0);
    put(1056, b"\xE5LD     TXT", 0x20, 0, 3, 9);
    put(1152, b"PERCHE~1TXT", 0x20, 0, 3, 700);
    put(1184, b"SUB        ", 0x10, 0x08, 4, 0);
    put(2048, b".          ", 0x10, 0, 4, 0);
    put(2080, b"EMPTY   \x1B  ", 0x20, 0, 0, 0);
    // "Perché no.txt", on two pieces: thirteen characters fit, so it ends with a zero.
    let sum = b"PERCHE~1TXT".iter().fold(0u8, |s, &c| s.rotate_right(1).wrapping_add(c));
    let units: Vec<u16> = "Perché, no.txt\0".encode_utf16().collect();
    for (piece, at) in [(2u8, 1088), (1, 1120)] {
        let e = &mut b[at..at + 32];
        e.fill(0xFF);
        (e[0], e[11], e[12], e[13]) = (if piece == 2 { 0x42 } else { 1 }, 0x0F, 0, sum);
        let places = (1..11).step_by(2).chain((14..26).step_by(2)).chain([28, 30]);
        for (unit, at) in units[(piece as usize - 1) * 13..].iter().zip(places) {
            e[at..at + 2].copy_from_slice(&unit.to_le_bytes());
        }
    }
    b[1536..2048].fill(b'a');
    b[2560..3072].fill(b'b');
    b
}

fn open(b: &[u8]) -> Option<Fat> {
    Fat::open(Volume::whole(disk::in_memory(b.to_vec())))
}

pub fn test() {
    let b = image();
    let Some(fat) = open(&b) else { return kcheck!(false) };
    kcheck!(names(&fat, "") == Ok(vec!["Perché, no.txt".to_string(), "sub".to_string()]));
    kcheck!(names(&fat, "\\SUB/.") == Ok(vec!["EMPTY.?".to_string()])); // no orders to the terminal
    let text = content(&fat, "sub\\..\\perchÉ, NO.txt");
    kcheck!(text.as_ref().is_ok_and(|t| t.len() == 700 && t[511] == b'a' && t[512] == b'b'));
    kcheck!(content(&fat, "perche~1.txt") == text && content(&fat, "sub/empty.?") == Ok(vec![]));
    kcheck!(content(&fat, "old.txt") == Err(Error::NotFound) && content(&fat, "..") == Err(Error::IsADirectory));
    kcheck!(names(&fat, "perche~1.txt") == Err(Error::NotADirectory));
    kcheck!(names(&fat, "perche~1.txt/x") == Err(Error::NotADirectory));

    let broken = |at: usize, value: u8| {
        let mut b = b.clone();
        b[at] = value;
        open(&b)
    };
    // The header: no signature, sectors of 3 bytes, no clusters, more than there is.
    kcheck!([(510, 0), (11, 3), (13, 3), (16, 0), (32, 21), (36, 0), (44, 1), (44, 20), (17, 1)]
        .iter()
        .all(|&(at, value)| broken(at, value).is_none()));
    // A file and a directory that go in circles, from the start and from further on. A chain
    // too short, one that goes outside, and a long name that is somebody else's.
    let file = |at, value| broken(at, value).map(|f| content(&f, "perche~1.txt").map(|t| t.len()));
    kcheck!(file(524, 3) == Some(Err(Error::Broken)) && file(524, 200) == Some(Err(Error::Broken)));
    kcheck!(file(1180, 0xFF) == Some(Ok(767)) && file(1181, 0xFF) == Some(Err(Error::Broken)));
    kcheck!(file(1172, 1) == Some(Err(Error::Broken))); // the upper half of where it starts
    let mut round = b.clone();
    round[532..536].copy_from_slice(&[5, 0, 0, 0]); // 3, then 5 for ever
    round[1182] = 1; // 65 KiB more: not even that much is there
    kcheck!(open(&round).map(|f| content(&f, "perche~1.txt")) == Some(Err(Error::Broken)));
    round[1180..1182].copy_from_slice(&[0, 8]);
    round[1182] = 0;
    kcheck!(open(&round).map(|f| content(&f, "perche~1.txt")) == Some(Err(Error::Broken)));
    round[520..524].copy_from_slice(&[2, 0, 0, 0]);
    round[1216..1536].fill(0xE5);
    kcheck!(open(&round).map(|f| (&f as &dyn Files).find("x")) == Some(Err(Error::Broken)));
    kcheck!(broken(1101, 0).map(|f| names(&f, "").map(|n| n[0].clone())) == Some(Ok("PERCHE~1.TXT".into())));

    let first = |at, value| broken(at, value).and_then(|f| names(&f, "").ok()?.into_iter().next());
    kcheck!(first(1152, b'Q') == Some("QERCHE~1.TXT".into()));
    kcheck!(first(1121, 0x1B) == Some("?erché, no.txt".into()));
    kcheck!(printable('\u{202E}') == '?' && printable('è') == 'è');

    // The largest directory there can be: 64 clusters of 32 KiB, and the last place used.
    let mut large = vec![0xE5; (2 + 64 * 64) * 512];
    large[..1024].copy_from_slice(&b[..1024]);
    large[13] = 64;
    large[32..34].copy_from_slice(&(2 + 64 * 64u16).to_le_bytes());
    for cluster in 2..66u32 {
        let next = if cluster == 65 { 0x0FFF_FFFF } else { cluster + 1 };
        large[512 + cluster as usize * 4..][..4].copy_from_slice(&next.to_le_bytes());
    }
    let end = large.len();
    large[end - 32..].copy_from_slice(&b[1184..1216]);
    kcheck!(open(&large).is_some_and(|f| (&f as &dyn Files).find("sub").is_ok() && names(&f, "") == Ok(vec!["sub".to_string()])));

    // Any word turned into garbage: the answer does not matter, coming back does.
    let mut answers = 0;
    for at in (0..64).chain(512..544).chain(1024..1216).chain(2048..2112).step_by(4) {
        for garbage in [0u32, 1, 0x0FFF_FFF7, u32::MAX] {
            let mut b = b.clone();
            b[at..at + 4].copy_from_slice(&garbage.to_le_bytes());
            if let Some(f) = open(&b) {
                let _ = (names(&f, "sub"), content(&f, "perche~1.txt"));
                answers += 1;
            }
        }
    }
    kcheck!(answers > 0);
}
