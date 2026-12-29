// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// exfat.rs — files in exFAT, the format of USB sticks and cards of more than 32 GB.
//
// Its clusters are chained like those of FAT32, or not at all when a file is in one
// piece. Each file takes several places in its directory, sealed together by a checksum:
// what is not whole is as good as absent. Read only.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::disk;
use crate::fat::{Clusters, u16_at, u32_at};
use crate::files::{Entry, Error, Files, content, names, printable};
use crate::ktest::kcheck;
use crate::volume::Volume;

/// No directory can be larger.
const LARGEST: u64 = 256 << 20;

const FILE: u8 = 0x85;
const STREAM: u8 = 0xC0;
const NAME: u8 = 0xC1;
/// Those in use have the highest bit, and those that belong to the one before the next.
const FOLLOWS: u8 = 0xC0;
const OPTIONAL: u8 = 0x20;

pub struct ExFat {
    clusters: Clusters,
    root: u32,
}

pub fn u64_at(b: &[u8], at: usize) -> u64 {
    u32_at(b, at) as u64 | (u32_at(b, at + 4) as u64) << 32
}

fn checksum(set: &[[u8; 32]]) -> u16 {
    let bytes = set.as_flattened().iter().enumerate().filter(|(i, _)| !matches!(i, 2 | 3));
    bytes.fold(0, |sum: u16, (_, &b)| sum.rotate_right(1).wrapping_add(b as u16))
}

/// All the places of a file, together.
fn file(set: &[[u8; 32]]) -> Option<Entry> {
    let [main, stream, names @ ..] = set else { return None };
    if stream[0] != STREAM || checksum(set) != u16_at(main, 2) {
        return None;
    }
    let len = stream[3] as usize;
    // What comes after the name can be ignored only if it says so.
    let (names, others) = names.split_at_checked(len.div_ceil(15))?;
    if names.iter().any(|e| e[0] != NAME) || others.iter().any(|e| e[0] & OPTIONAL == 0) {
        return None;
    }
    let units = names.iter();
    let units: Vec<u16> = units.flat_map(|e| (2..32).step_by(2).map(|at| u16_at(e, at))).collect();
    let name = char::decode_utf16(units.get(..len).filter(|n| !n.is_empty())?.iter().copied());
    let (written, size) = (u64_at(stream, 8), u64_at(stream, 24));
    (written <= size).then(|| Entry {
        name: name.map(|c| printable(c.unwrap_or(char::REPLACEMENT_CHARACTER))).collect(),
        short: String::new(),
        is_directory: main[4] & 0x10 != 0,
        size,
        written,
        first: u32_at(stream, 20) as u64,
        contiguous: stream[1] & 2 != 0,
    })
}

impl ExFat {
    /// None: it is something else, or it makes no sense.
    pub fn open(volume: Volume) -> Option<Self> {
        let own = volume.disk.identity.sector;
        let mut b = vec![0; own];
        volume.read(0, &mut b).ok()?;
        let is_exfat = b[3..11] == *b"EXFAT   "
            && b[11..64].iter().all(|&x| x == 0) // where the older ones say how they are made
            && b[510..512] == [0x55, 0xAA]
            && b[105] == 1; // the version
        let (sector, cluster, tables) = (b[108], b[109], b[110]);
        if !is_exfat || !(9..=12).contains(&sector) || cluster > 25 - sector || !matches!(tables, 1 | 2) {
            return None;
        }
        let sector = 1u64 << sector;
        let [table, table_len, data, count] = [80, 84, 88, 92].map(|at| u32_at(&b, at) as u64);
        let copy = (b[106] & 1) as u64;
        let size = sector << cluster;
        let data = data * sector;
        let whole = sector.is_multiple_of(own as u64)
            && table > 0
            && copy < tables as u64
            && (table + table_len * tables as u64) * sector <= data
            && (count + 2) * 4 <= table_len * sector
            && count <= 0xFFFF_FFF5
            && count.checked_mul(size)?.checked_add(data)? <= volume.bytes();
        let clusters = Clusters {
            volume,
            sector,
            size,
            table: (table + copy * table_len) * sector,
            data,
            count: count as u32,
            mask: u32::MAX,
        };
        let root = u32_at(&b, 96);
        (whole && clusters.has(root)).then_some(ExFat { clusters, root })
    }
}

impl Files for ExFat {
    fn format(&self) -> &'static str {
        "exFAT"
    }

    fn volume(&self) -> &Volume {
        &self.clusters.volume
    }

    /// Nobody says how long it is: it ends with its chain.
    fn root(&self) -> Entry {
        Entry { is_directory: true, first: self.root as u64, size: u64::MAX, ..Entry::default() }
    }

    fn content(&self, file: &Entry, each: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), Error> {
        self.clusters.content(file, each)
    }

    fn entries(&self, directory: &Entry, each: &mut dyn FnMut(Entry) -> bool) -> Result<(), Error> {
        if directory.size == 0 {
            return Ok(());
        }
        let mut left = directory.size.min(LARGEST);
        let mut in_circles = false;
        let mut set: Vec<[u8; 32]> = Vec::new();
        self.clusters.follow(directory.first as u32, directory.contiguous, &mut |piece| {
            if left == 0 {
                // It was as long as it said, or it is longer than any can be.
                in_circles = directory.size > LARGEST;
                return false;
            }
            left -= left.min(piece.len() as u64);
            for e in piece.as_chunks::<32>().0 {
                if e[0] == 0 {
                    return false;
                }
                if e[0] == FILE {
                    set.clear();
                } else if set.is_empty() || e[0] & FOLLOWS != FOLLOWS {
                    set.clear(); // the label, the map of what is free, something deleted
                    continue;
                }
                set.push(*e);
                if set.len() > set[0][1] as usize {
                    let entry = file(&set);
                    set.clear();
                    if entry.is_some_and(|e| !each(e)) {
                        return false;
                    }
                }
            }
            true
        })?;
        if in_circles { Err(Error::Broken) } else { Ok(()) }
    }
}

/// The places of a file, with their checksum.
fn put(b: &mut [u8], name: &str, kind: u8, flags: u8, first: u8, written: u16, size: u16) -> usize {
    let units: Vec<u16> = name.encode_utf16().collect();
    let mut set = vec![[0u8; 32]; 2 + units.len().div_ceil(15)];
    (set[0][0], set[0][1], set[0][4]) = (0x85, set.len() as u8 - 1, kind);
    let s = &mut set[1];
    (s[0], s[1], s[3], s[20]) = (0xC0, flags, units.len() as u8, first);
    s[8..10].copy_from_slice(&written.to_le_bytes());
    s[24..26].copy_from_slice(&size.to_le_bytes());
    for (e, part) in set[2..].iter_mut().zip(units.chunks(15)) {
        e[0] = 0xC1;
        for (into, unit) in e[2..].chunks_exact_mut(2).zip(part) {
            into.copy_from_slice(&unit.to_le_bytes());
        }
    }
    let sum = checksum(&set).to_le_bytes();
    set[0][2..4].copy_from_slice(&sum);
    b[..set.len() * 32].copy_from_slice(set.as_flattened());
    set.len() * 32
}

/// 20 sectors: the header, the table, then the clusters, of a sector each.
pub fn image() -> Vec<u8> {
    let mut b = vec![0u8; 20 * 512];
    b[..11].copy_from_slice(b"\xEB\x76\x90EXFAT   ");
    for (at, value) in [(72, 20), (80, 1), (84, 1), (88, 2), (92, 18), (96, 2), (105, 1), (108, 9), (110, 1)] {
        b[at] = value;
    }
    b[510..512].copy_from_slice(&[0x55, 0xAA]);
    // The root in 2, a file in 3 and 5. The rest has no chain.
    for (cluster, next) in [(2, u32::MAX), (3, 5), (5, u32::MAX)] {
        b[512 + cluster * 4..][..4].copy_from_slice(&next.to_le_bytes());
    }
    let mut at = 1024;
    (b[at], b[at + 32]) = (0x83, 0x81);
    at += 64;
    at += put(&mut b[at..], "Perché un nome lungo.txt", 0x20, 1, 3, 600, 700);
    at += put(&mut b[at..], "Sub", 0x10, 3, 4, 512, 512);
    at += put(&mut b[at..], "one piece", 0x20, 3, 6, 1000, 1000);
    b[at] = 0x05; // deleted
    put(&mut b[2048..], "\x1Bempty", 0x20, 1, 0, 0, 0);
    b[1536..2048].fill(b'a');
    b[2560..3072].fill(b'b');
    b[3072..4096].fill(b'c');
    b
}

fn open(b: &[u8]) -> Option<ExFat> {
    ExFat::open(Volume::whole(disk::in_memory(b.to_vec())))
}

pub fn test() {
    // Worked out elsewhere, from the formula of the specification.
    kcheck!(checksum(&[core::array::from_fn(|i| i as u8)]) == 0x0009);
    let b = image();
    let Some(files) = open(&b) else { return kcheck!(false) };
    let all = ["Perché un nome lungo.txt", "Sub", "one piece"].map(|n| n.to_string());
    kcheck!(names(&files, "") == Ok(all.to_vec()));
    kcheck!(names(&files, "sub") == Ok(vec!["?empty".to_string()]));
    let text = content(&files, "/perchÉ un nome lungo.txt");
    kcheck!(text.as_ref().is_ok_and(|t| t.len() == 700 && t[511] == b'a' && t[512] == b'b'));
    // Up to where it was written, and not what was there before.
    kcheck!(text.is_ok_and(|t| t[599] == b'b' && t[600..].iter().all(|&c| c == 0)));
    kcheck!(content(&files, "sub/../One Piece") == Ok(vec![b'c'; 1000]));
    kcheck!(content(&files, "sub/?empty") == Ok(vec![]));

    let broken = |at: usize, value: u8| {
        let mut b = b.clone();
        b[at] = value;
        open(&b)
    };
    // The name, a zero that is missing, sectors, clusters, tables, where things are.
    kcheck!([(3, b'e'), (20, 1), (105, 2), (108, 8), (108, 13), (109, 17), (110, 0), (106, 1),
        (80, 0), (84, 2), (84, 0), (92, 19), (92, 127), (95, 0xFF), (96, 1), (96, 20), (510, 0)]
        .iter()
        .all(|&(at, value)| broken(at, value).is_none()));
    // Any bit of a file changed, and it is not there.
    kcheck!((1088..1216).filter(|at| at % 32 != 0).all(|at| {
        broken(at, b[at] ^ 4).is_some_and(|f| names(&f, "").is_ok_and(|n| n == all[1..]))
    }));
    let read = |at, value| broken(at, value).map(|f| content(&f, all[0].as_str()));
    kcheck!(read(524, 200) == Some(Err(Error::Broken)) && read(524, 0) == Some(Err(Error::Broken)));

    // Not the end, for who has 32 bits and not 28.
    kcheck!(read(527, 0x10) == Some(Err(Error::Broken)));

    // The root in circles.
    let mut round = b.clone();
    round[520..524].copy_from_slice(&[2, 0, 0, 0]);
    round[1504..1536].fill(5);
    round[1440..1504].fill(5);
    kcheck!(open(&round).map(|f| names(&f, "")) == Some(Err(Error::Broken)));

    // A directory in one piece, on two clusters: what is after them is not in it.
    let mut two = b.clone();
    put(&mut two[1216..], "Sub", 0x10, 3, 8, 1024, 1024);
    two[4096..5632].fill(5);
    put(&mut two[5120 - 96..], "last", 0x20, 1, 0, 0, 0);
    put(&mut two[5120..], "outside", 0x20, 1, 0, 0, 0);
    kcheck!(open(&two).map(|f| names(&f, "sub")) == Some(Ok(vec!["last".to_string()])));
    put(&mut two[1216..], "Sub", 0x10, 1, 0, 0, 0); // nothing in it, and nowhere
    kcheck!(open(&two).map(|f| names(&f, "sub")) == Some(Ok(vec![])));

    // Two tables, and the second is the good one.
    let mut second = [&b[..512], &[0; 512], &b[512..19 * 512]].concat();
    (second[88], second[92], second[106], second[110]) = (3, 17, 1, 2);
    kcheck!(open(&second).is_some_and(|f| content(&f, all[0].as_str()).is_ok_and(|t| t.len() == 700)));

    // One more place at the end of a file: one that can be ignored, and one that cannot.
    let more = |kind| {
        let mut b = b.clone();
        (b[1313], b[1408]) = (3, kind);
        let sum = checksum(b[1312..1440].as_chunks().0);
        b[1314..1316].copy_from_slice(&sum.to_le_bytes());
        open(&b).and_then(|f| names(&f, "").ok()).map(|n| n.len())
    };
    kcheck!(more(0xE0) == Some(3) && more(0xC2) == Some(2) && more(0xC1) == Some(2));

    // Any word turned into garbage: the answer does not matter, coming back does.
    let mut answers = 0;
    for at in (64..112).chain(512..544).chain(1024..1504).chain(2048..2144).step_by(4) {
        for garbage in [0u32, 1, 0xFFFF_FFF7, u32::MAX] {
            let mut b = b.clone();
            b[at..at + 4].copy_from_slice(&garbage.to_le_bytes());
            if let Some(f) = open(&b) {
                let _ = (names(&f, "sub"), all.each_ref().map(|n| content(&f, n)));
                answers += 1;
            }
        }
    }
    kcheck!(answers > 0);

    // With the checksum right, so that the rest has to hold by itself.
    let sealed = |flags, first, written, size| {
        let mut b = b.clone();
        put(&mut b[1088..], &all[0], 0x20, flags, first, written, size);
        open(&b).map(|f| content(&f, &all[0]).map(|t| t.len()))
    };
    kcheck!(sealed(1, 3, 1024, 1024) == Some(Ok(1024)) && sealed(1, 3, 0, 1025) == Some(Err(Error::Broken)));
    kcheck!(sealed(3, 18, 1024, 1024) == Some(Ok(1024)) && sealed(3, 18, 0, 1025) == Some(Err(Error::Broken)));
    kcheck!(sealed(1, 0, 1, 1) == Some(Err(Error::Broken)) && sealed(1, 3, 2, 1) == Some(Err(Error::NotFound)));
}
