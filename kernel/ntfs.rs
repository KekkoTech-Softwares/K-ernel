// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// ntfs.rs — files in NTFS, the format of the disks of Windows.
//
// Everything is a file with a record that describes it, even the table of the records.
// A record is a list of attributes: the name, the content, the index of a directory. A
// small one is written right there; for the others there is a map of where their pieces
// are on the disk. If it is all too much for one record, it goes on in others, and an
// attribute of the first says which. Read only.
//
// ponytail: the journal is not looked at. If Windows was not shut down (or only half, as
// it does to start faster), what it had not finished is seen as it was. Together with
// writing, that needs it anyway.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::disk::{self, CHUNK};
use crate::exfat::u64_at;
use crate::fat::{u16_at, u32_at};
use crate::files::{Entry, Error, Files, content, names, printable};
use crate::ktest::kcheck;
use crate::volume::Volume;

// The attributes.
const LIST: u32 = 0x20;
const DATA: u32 = 0x80;
const INDEX_ROOT: u32 = 0x90;
const INDEX_BLOCKS: u32 = 0xA0;
const BITMAP: u32 = 0xB0;
const REPARSE: u32 = 0xC0;
const END: u32 = u32::MAX;

/// The name of the index of a directory. The content of a file has none.
const BY_NAME: &str = "$I30";
/// The number of the root. Those of NTFS itself come before FIRST_USER.
const ROOT: u64 = 5;
const FIRST_USER: u64 = 16;
/// Where these are inside a record, and in a block of an index.
const FLAGS: usize = 22;
const HEADER: usize = 24;

/// No list is longer.
const LONGEST_LIST: u64 = 256 << 10;
/// Of one file, zeroes included: in bytes it is still a number of 64 bits.
const MOST_CLUSTERS: u64 = 1 << 41;
/// The pieces of one file.
// ponytail: all of the map in memory. In windows, when somebody has a file in more.
const MOST_RUNS: usize = 1 << 15;
/// Of the table, that stays in memory.
const MOST_TABLE_RUNS: usize = 1 << 12;

pub struct Ntfs {
    volume: Volume,
    /// Bytes in a cluster, and in a record.
    cluster: u64,
    record: usize,
    clusters: u64,
    /// The table of the records.
    table: Stream,
}

/// A piece of a file: where it starts there, and on the disk. None: zeroes, that nobody
/// has written.
#[derive(Clone, Copy)]
struct Run {
    start: u64,
    cluster: Option<u64>,
}

/// The content of an attribute.
#[derive(Default)]
struct Stream {
    /// If it is in the record.
    here: Option<Vec<u8>>,
    runs: Vec<Run>,
    /// How many clusters the runs cover.
    end: u64,
    size: u64,
    /// After this there are zeroes, whatever the disk says.
    written: u64,
}

/// The first record of a file.
struct Node {
    number: u64,
    record: Vec<u8>,
}

/// A number of a record, and which of the files that have had it.
fn split(reference: u64) -> (u64, u16) {
    (reference & 0xFFFF_FFFF_FFFF, (reference >> 48) as u16)
}

/// The end of each sector was put aside, and a mark written in its place: if one is
/// different, it was not all written. Puts everything back.
fn repair(b: &mut [u8], magic: &[u8; 4]) -> Result<(), Error> {
    let (at, count) = (u16_at(b, 4) as usize, u16_at(b, 6) as usize);
    if b[..4] != *magic || !at.is_multiple_of(2) || count != b.len() / 512 + 1 || at + 2 * count > 510 {
        return Err(Error::Broken);
    }
    let marks = b[at..at + 2 * count].to_vec();
    for (sector, good) in b.chunks_exact_mut(512).zip(marks[2..].chunks_exact(2)) {
        if sector[510..] != marks[..2] {
            return Err(Error::Broken);
        }
        sector[510..].copy_from_slice(good);
    }
    Ok(())
}

/// The attributes of a record. The first that makes no sense ends them.
fn attributes(record: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = record.get(u16_at(record, 20) as usize..).unwrap_or_default();
    core::iter::from_fn(move || {
        if rest.len() < 24 || u32_at(rest, 0) == END {
            return None;
        }
        let (this, after) = rest.split_at_checked(u32_at(rest, 4) as usize).filter(|p| p.0.len() >= 24)?;
        rest = after;
        Some(this)
    })
}

fn is_called(b: &[u8], at: usize, len: u8, name: &str) -> bool {
    let units = b.get(at..at + 2 * len as usize).unwrap_or_default().as_chunks::<2>().0;
    len as usize == units.len() && units.iter().map(|&u| u16::from_le_bytes(u)).eq(name.encode_utf16())
}

/// The part of an attribute that starts from this cluster of it.
fn attribute<'a>(record: &'a [u8], kind: u32, name: &str, from: u64) -> Option<&'a [u8]> {
    attributes(record).find(|a| {
        let start = if a[8] == 0 { Some(0) } else { a.get(16..24).map(|s| u64_at(s, 0)) };
        u32_at(a, 0) == kind && is_called(a, u16_at(a, 10) as usize, a[9], name) && start == Some(from)
    })
}

impl Stream {
    /// Adds what a record says of it, that has to be the next part.
    fn add(&mut self, a: &[u8], clusters: u64) -> Result<(), Error> {
        if a[8] == 0 {
            let (len, at) = (u32_at(a, 16) as usize, u16_at(a, 20) as usize);
            let content = a.get(at..at + len).filter(|_| self.end == 0 && self.here.is_none());
            self.here = Some(content.ok_or(Error::Broken)?.to_vec());
            (self.size, self.written) = (len as u64, len as u64);
            return Ok(());
        }
        // Compressed, or encrypted. In the record there is neither.
        if u16_at(a, 12) & 0x40FF != 0 {
            return Err(Error::Unknown);
        }
        if a.len() < 64 || u64_at(a, 16) != self.end || self.here.is_some() {
            return Err(Error::Broken);
        }
        if self.end == 0 {
            (self.size, self.written) = (u64_at(a, 48), u64_at(a, 56));
        }
        let mut map = a.get(u16_at(a, 32) as usize..).ok_or(Error::Broken)?;
        let mut cluster = 0i64;
        while let [sizes, rest @ ..] = map
            && *sizes != 0
        {
            let (len, at) = ((sizes & 15) as usize, (sizes >> 4) as usize);
            let (numbers, after) = rest.split_at_checked(len + at).ok_or(Error::Broken)?;
            // Little endian, with a sign.
            let number = |b: &[u8]| {
                let sign = b.last().map_or(0, |&b| (b as i8 >> 7) as i64);
                b.iter().rev().fold(sign, |n, &b| n << 8 | b as i64)
            };
            if len > 8 || at > 8 {
                return Err(Error::Broken);
            }
            let len = u64::try_from(number(&numbers[..len])).ok().filter(|&n| n > 0).ok_or(Error::Broken)?;
            let mut run = Run { start: self.end, cluster: None };
            if at > 0 {
                // Each one is told from the one before.
                cluster = cluster.checked_add(number(&numbers[numbers.len() - at..])).ok_or(Error::Broken)?;
                let first = u64::try_from(cluster).map_err(|_| Error::Broken)?;
                if first.checked_add(len).is_none_or(|end| end > clusters) {
                    return Err(Error::Broken);
                }
                run.cluster = Some(first);
            }
            if self.runs.len() == MOST_RUNS {
                return Err(Error::Unknown);
            }
            self.runs.push(run);
            self.end = self.end.checked_add(len).filter(|&e| e <= MOST_CLUSTERS).ok_or(Error::Broken)?;
            map = after;
        }
        Ok(())
    }
}

/// The places of an index, from its header on.
fn index(b: &[u8], header: usize, each: &mut dyn FnMut(Entry) -> bool) -> Result<bool, Error> {
    let area = b.get(header..).filter(|a| a.len() >= 16).ok_or(Error::Broken)?;
    let (first, end) = (u32_at(area, 0) as usize, u32_at(area, 4) as usize);
    let mut rest = area.get(first..end).ok_or(Error::Broken)?;
    loop {
        if rest.len() < 16 {
            return Err(Error::Broken);
        }
        let (len, key, flags) = (u16_at(rest, 8) as usize, u16_at(rest, 10) as usize, u16_at(rest, 12));
        if flags & 2 != 0 {
            return Ok(true); // the last one has no name
        }
        let (this, after) = rest.split_at_checked(len).filter(|p| p.0.len() >= 16).ok_or(Error::Broken)?;
        let name = this.get(16..16 + key).and_then(|key| entry(u64_at(this, 0), key)).ok_or(Error::Broken)?;
        // Not those of NTFS itself, nor the root, that is inside itself.
        // ponytail: nor the names for who only knows eleven characters, that have a place of
        // their own. When somebody types one.
        if split(name.first).0 >= FIRST_USER && this[16 + 65] != 2 && !each(name) {
            return Ok(false);
        }
        rest = after;
    }
}

/// What an index says of a file.
fn entry(reference: u64, key: &[u8]) -> Option<Entry> {
    let units = key.get(66..66 + 2 * *key.get(64)? as usize).filter(|n| !n.is_empty())?;
    let name = char::decode_utf16(units.as_chunks::<2>().0.iter().map(|&u| u16::from_le_bytes(u)));
    let size = u64_at(key, 48);
    Some(Entry {
        name: name.map(|c| printable(c.unwrap_or(char::REPLACEMENT_CHARACTER))).collect(),
        short: String::new(),
        is_directory: u32_at(key, 56) & 0x1000_0000 != 0,
        size,
        written: size,
        first: reference,
        contiguous: false,
    })
}

impl Ntfs {
    /// None: it is something else, or it makes no sense.
    pub fn open(volume: Volume) -> Option<Self> {
        let own = volume.disk.identity.sector as u64;
        let mut b = vec![0; own as usize];
        volume.read(0, &mut b).ok()?;
        // A small number is how many, a large one is the power of two, with a minus.
        let size = |n: u8, unit: u64| match n {
            1..=128 => Some(n as u64 * unit),
            244.. => Some(1 << n.wrapping_neg()),
            _ => None,
        };
        let sector = u16_at(&b, 11) as u64;
        if b[3..11] != *b"NTFS    " || b[510..512] != [0x55, 0xAA] || !matches!(sector, 512 | 1024 | 2048 | 4096) {
            return None;
        }
        let cluster = match b[13] {
            n @ 1..=128 => n as u64 * sector,
            n @ 244.. => sector << n.wrapping_neg(),
            _ => return None,
        };
        let record = size(b[64], cluster)?;
        let (sectors, table) = (u64_at(&b, 40), u64_at(&b, 48));
        let clusters = sectors / (cluster / sector);
        let sane = cluster.is_power_of_two()
            && (own..=2 << 20).contains(&cluster)
            && matches!(record, 1024 | 2048 | 4096)
            && record >= own
            && sectors.checked_mul(sector)? <= volume.bytes();
        let count = record.div_ceil(cluster);
        if !sane || table.checked_add(count)? > clusters {
            return None;
        }
        // The first record is the one of the table itself: from there the rest of it, that
        // may be described by records that are in the parts already known.
        let first = Stream {
            runs: vec![Run { start: 0, cluster: Some(table) }],
            end: count,
            size: record,
            written: record,
            here: None,
        };
        let mut files = Ntfs { volume, cluster, record: record as usize, clusters, table: first };
        let base = files.record(0).ok()?;
        let mut all = Stream::default();
        all.add(attribute(&base, DATA, "", 0)?, clusters).ok()?;
        files.table = all;
        let base = Node { number: 0, record: base };
        for (from, number) in files.others(&base, DATA, "").ok()? {
            if from != 0 {
                let next = files.record(number).ok()?;
                files.table.add(attribute(&next, DATA, "", from)?, clusters).ok()?;
            }
        }
        let whole = files.table.here.is_none()
            && files.table.runs.len() <= MOST_TABLE_RUNS
            && files.table.size <= files.table.end * cluster;
        let root = files.node(ROOT, true);
        (whole && root.is_ok()).then_some(files)
    }

    /// `at` and the length are whole sectors, except for what is in the record.
    fn read(&self, s: &Stream, mut at: u64, mut into: &mut [u8]) -> Result<(), Error> {
        if let Some(here) = &s.here {
            let from = here.get(at as usize..).unwrap_or_default();
            let len = from.len().min(into.len());
            into[..len].copy_from_slice(&from[..len]);
            return Ok(());
        }
        while !into.is_empty() {
            let i = s.runs.partition_point(|r| r.start <= at / self.cluster);
            let run = i.checked_sub(1).map(|i| s.runs[i]).ok_or(Error::Broken)?;
            let end = s.runs.get(i).map_or(s.end, |r| r.start) * self.cluster;
            let len = end.saturating_sub(at).min(into.len() as u64);
            if len == 0 {
                return Err(Error::Broken);
            }
            let (part, rest) = into.split_at_mut(len as usize);
            match run.cluster {
                Some(c) => self.volume.read(c * self.cluster + (at - run.start * self.cluster), part)?,
                None => part.fill(0),
            }
            at += len;
            into = rest;
        }
        Ok(())
    }

    /// All of it, a piece at a time.
    fn each(&self, s: &Stream, each: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), Error> {
        if s.here.is_none() && s.size > s.end * self.cluster || s.written > s.size {
            return Err(Error::Broken);
        }
        let mut piece = vec![0; CHUNK];
        for at in (0..s.size).step_by(CHUNK) {
            let len = (s.size - at).min(CHUNK as u64) as usize;
            let written = s.written.saturating_sub(at).min(len as u64) as usize;
            let sector = self.volume.disk.identity.sector;
            self.read(s, at, &mut piece[..written.next_multiple_of(sector)])?;
            piece[written..].fill(0);
            if !each(&piece[..len]) {
                break;
            }
        }
        Ok(())
    }

    fn all(&self, s: &Stream, most: u64) -> Result<Vec<u8>, Error> {
        if s.size > most {
            return Err(Error::Broken);
        }
        let mut all = Vec::with_capacity(s.size as usize);
        self.each(s, &mut |piece| {
            all.extend_from_slice(piece);
            true
        })?;
        Ok(all)
    }

    fn record(&self, number: u64) -> Result<Vec<u8>, Error> {
        let at = number.checked_mul(self.record as u64).ok_or(Error::Broken)?;
        if at >= self.table.written {
            return Err(Error::Broken);
        }
        let mut b = vec![0; self.record];
        self.read(&self.table, at, &mut b)?;
        repair(&mut b, b"FILE")?;
        let used = u32_at(&b, 24) as usize;
        if used > b.len() || u16_at(&b, FLAGS) & 1 == 0 {
            return Err(Error::Broken);
        }
        b.truncate(used.max(48));
        Ok(b)
    }

    /// The first record of a file, if it is still the one that was meant.
    fn node(&self, reference: u64, is_directory: bool) -> Result<Node, Error> {
        let (number, sequence) = split(reference);
        let b = self.record(number)?;
        let same = sequence == 0 || sequence == u16_at(&b, 16);
        if !same || u64_at(&b, 32) != 0 || (u16_at(&b, FLAGS) & 2 != 0) != is_directory {
            return Err(Error::Broken);
        }
        // The content is not here, and only who has written this knows where it is. For a
        // directory, only if it is another name of something else.
        let node = Node { number, record: b };
        if let Some(kind) = self.stream(&node, REPARSE, "")? {
            let kind = self.all(&kind, 16 << 10)?;
            if !is_directory || kind.len() < 4 || u32_at(&kind, 0) & 0x2000_0000 != 0 {
                return Err(Error::Unknown);
            }
        }
        Ok(node)
    }

    /// Which records have the parts of an attribute, and from where, if it has a list.
    fn others(&self, base: &Node, kind: u32, name: &str) -> Result<Vec<(u64, u64)>, Error> {
        let Some(a) = attribute(&base.record, LIST, "", 0) else { return Ok(Vec::new()) };
        let mut list = Stream::default();
        list.add(a, self.clusters)?;
        let list = self.all(&list, LONGEST_LIST)?;
        let (mut rest, mut found) = (&list[..], Vec::new());
        while rest.len() >= 26 {
            let len = u16_at(rest, 4) as usize;
            let (this, after) = rest.split_at_checked(len).filter(|p| p.0.len() >= 26).ok_or(Error::Broken)?;
            if u32_at(this, 0) == kind && is_called(this, this[7] as usize, this[6], name) {
                // In order, or the same one could be there ten thousand times.
                let from = u64_at(this, 8);
                if found.last().is_some_and(|l: &(u64, u64)| l.0 >= from) {
                    return Err(Error::Broken);
                }
                found.push((from, split(u64_at(this, 16)).0));
            }
            rest = after;
        }
        Ok(found)
    }

    /// An attribute, from all the records that have a part of it. None: it is not there.
    fn stream(&self, base: &Node, kind: u32, name: &str) -> Result<Option<Stream>, Error> {
        let mut all = Stream::default();
        let others = self.others(base, kind, name)?;
        if others.is_empty() {
            let Some(a) = attribute(&base.record, kind, name, 0) else { return Ok(None) };
            all.add(a, self.clusters)?;
            return Ok(Some(all));
        }
        for (from, at) in others {
            let record;
            let b = if at == base.number {
                &base.record
            } else {
                record = self.record(at)?;
                if split(u64_at(&record, 32)).0 != base.number {
                    return Err(Error::Broken); // it is of another file
                }
                &record
            };
            all.add(attribute(b, kind, name, from).ok_or(Error::Broken)?, self.clusters)?;
        }
        Ok(Some(all))
    }
}

impl Files for Ntfs {
    fn format(&self) -> &'static str {
        "NTFS"
    }

    fn volume(&self) -> &Volume {
        &self.volume
    }

    fn root(&self) -> Entry {
        Entry { is_directory: true, first: ROOT, ..Entry::default() }
    }

    fn content(&self, file: &Entry, each: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), Error> {
        let base = self.node(file.first, false)?;
        // What the directory said of its size may be old: this is the true one.
        let data = self.stream(&base, DATA, "")?.ok_or(Error::Broken)?;
        self.each(&data, each)
    }

    fn entries(&self, directory: &Entry, each: &mut dyn FnMut(Entry) -> bool) -> Result<(), Error> {
        let base = self.node(directory.first, true)?;
        let root = self.stream(&base, INDEX_ROOT, BY_NAME)?.and_then(|s| s.here).ok_or(Error::Broken)?;
        if !index(&root, 16, each)? || root[28] & 1 == 0 {
            return Ok(()); // it is all there
        }
        // The rest is a tree of blocks. The order does not matter: from the first to the
        // last, those in use.
        let size = u32_at(&root, 8) as usize;
        let sector = self.volume.disk.identity.sector;
        if !size.is_power_of_two() || !(sector.max(512)..=64 << 10).contains(&size) {
            return Err(Error::Broken);
        }
        let blocks = self.stream(&base, INDEX_BLOCKS, BY_NAME)?.ok_or(Error::Broken)?;
        let used = self.stream(&base, BITMAP, BY_NAME)?.ok_or(Error::Broken)?;
        let used = self.all(&used, 128 << 10)?;
        let count = blocks.size / size as u64;
        if count > used.len() as u64 * 8 {
            return Err(Error::Broken);
        }
        let unit = if self.cluster <= size as u64 { self.cluster } else { 512 };
        let mut b = vec![0; size];
        for i in 0..count {
            if used[i as usize / 8] & 1 << (i % 8) == 0 {
                continue;
            }
            let at = i * size as u64;
            if at + size as u64 > blocks.written {
                return Err(Error::Broken);
            }
            self.read(&blocks, at, &mut b)?;
            repair(&mut b, b"INDX")?;
            // Each says which it is: the same one cannot be there a thousand times.
            if u64_at(&b, 16) != at / unit {
                return Err(Error::Broken);
            }
            if !index(&b, HEADER, each)? {
                break;
            }
        }
        Ok(())
    }
}

fn put(b: &mut [u8], at: usize, value: &[u8]) {
    b[at..at + value.len()].copy_from_slice(value);
}

/// An attribute that is all in the record.
fn here(kind: u8, name: &str, value: &[u8]) -> Vec<u8> {
    let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let at = (24 + name.len()).next_multiple_of(8);
    let mut a = vec![0; (at + value.len()).next_multiple_of(8)];
    (a[0], a[4], a[9], a[10]) = (kind, a.len() as u8, name.len() as u8 / 2, 24);
    a[5] = (a.len() >> 8) as u8;
    a[20] = at as u8;
    put(&mut a, 16, &(value.len() as u16).to_le_bytes());
    put(&mut a, 24, &name);
    put(&mut a, at, value);
    a
}

/// One with a map.
fn away(kind: u8, name: &str, from: u8, size: u16, written: u16, map: &[u8]) -> Vec<u8> {
    let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let at = 64 + name.len();
    let mut a = vec![0; (at + map.len() + 1).next_multiple_of(8)];
    (a[0], a[4], a[8], a[9], a[10]) = (kind, a.len() as u8, 1, name.len() as u8 / 2, 64);
    (a[16], a[32]) = (from, at as u8);
    put(&mut a, 48, &size.to_le_bytes());
    put(&mut a, 56, &written.to_le_bytes());
    put(&mut a, 64, &name);
    put(&mut a, at, map);
    a
}

/// Takes the end of each sector away, and leaves the mark.
fn seal(b: &mut [u8], at: usize) {
    (b[4], b[6]) = (at as u8, 3);
    put(b, at, &[7, 7]);
    for i in 1..3 {
        b.copy_within(i * 512 - 2..i * 512, at + 2 * i);
        put(b, i * 512 - 2, &[7, 7]);
    }
}

fn record(flags: u8, base: u8, parts: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![0; 1024];
    put(&mut b, 0, b"FILE");
    (b[16], b[20], b[22], b[32]) = (3, 56, flags, base);
    let mut all = parts.concat();
    all.extend([0xFF; 8]);
    put(&mut b, 56, &all);
    put(&mut b, 24, &(56 + all.len() as u16).to_le_bytes());
    seal(&mut b, 48);
    b
}

/// The places of an index: number of the file, kind of the name, directory or not, name.
fn places(all: &[(u8, u8, bool, &str)], more: u8) -> Vec<u8> {
    let mut b = vec![0; 16];
    for &(number, space, is_directory, name) in all {
        let units: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut e = vec![0; (82 + units.len()).next_multiple_of(8)];
        (e[0], e[6], e[8], e[10]) = (number, 3, e.len() as u8, 66 + units.len() as u8);
        (e[64], e[75], e[80], e[81]) = (99, (is_directory as u8) << 4, units.len() as u8 / 2, space);
        put(&mut e, 82, &units);
        b.extend(e);
    }
    b.extend([0, 0, 0, 0, 0, 0, 0, 0, 16, 0, 0, 0, 2, 0, 0, 0]);
    let len = (b.len() as u32).to_le_bytes();
    (b[0], b[12]) = (16, more);
    put(&mut b, 4, &len);
    b
}

const SECTOR: usize = 512;
/// Where a record is in the image.
const fn place(number: usize) -> usize {
    SECTOR * if number < 16 { 4 + 2 * number } else { 20 + 2 * (number - 16) }
}

/// 64 sectors, and as many clusters. Of the table there are the records from 0 to 5, and
/// those from 16 to 23: in the middle, nothing.
pub fn image() -> Vec<u8> {
    let mut b = vec![0u8; 64 * SECTOR];
    put(&mut b, 0, b"\xEB\x52\x90NTFS    ");
    for (at, value) in [(12, 2), (13, 1), (40, 63), (48, 4), (64, 0xF6), (68, 1), (510, 0x55), (511, 0xAA)] {
        b[at] = value;
    }
    let facts = here(0x10, "", &[0; 48]);
    let root = |all: &[_], more| {
        let mut r = vec![0x30, 0, 0, 0, 1, 0, 0, 0, 0, 4, 0, 0, 1, 0, 0, 0];
        r.extend(places(all, more));
        here(0x90, "$I30", &r)
    };
    let in_list = |kind: u8, from: u8, number: u8| {
        let mut e = [0; 32];
        (e[0], e[4], e[7], e[8], e[16], e[22]) = (kind, 32, 26, from, number, 3);
        e
    };
    let mut set = |number, flags, base, parts: &[Vec<u8>]| {
        put(&mut b, place(number), &record(flags, base, parts));
    };
    // 12 from 4, 20 of nothing, 16 from 20.
    set(0, 1, 0, &[facts.clone(), away(0x80, "", 0, 24 * 1024, 24 * 1024, &[0x11, 12, 4, 0x01, 20, 0x11, 16, 16])]);
    let all = [
        (5, 3, true, "."),
        (0, 3, false, "$MFT"),
        (16, 1, false, "Perché no.txt"),
        (16, 2, false, "PERCHE~1.TXT"),
        (17, 0, true, "Sub"),
        (19, 3, false, "parts"),
    ];
    set(5, 3, 0, &[facts.clone(), root(&all, 0)]);
    // 2 from 50, 1 from 40: ten back.
    set(16, 1, 0, &[facts.clone(), here(0x80, "other", b"no"), away(0x80, "", 0, 1200, 1100, &[0x11, 2, 50, 0x11, 1, 0xF6, 0, 0, 0, 0, 0, 0])]);
    // Two blocks, from 42, and only the second is in use.
    let blocks = away(0xA0, "$I30", 0, 2048, 2048, &[0x11, 4, 42]);
    set(17, 3, 0, &[facts.clone(), root(&[(18, 3, false, "small")], 1), blocks, here(0xB0, "$I30", &[2])]);
    set(18, 1, 0, &[facts.clone(), here(0x80, "", b"hello")]);
    let list = [in_list(0x80, 0, 20), in_list(0x80, 1, 21)].concat();
    set(19, 1, 0, &[facts.clone(), here(0x20, "", &list)]);
    set(20, 1, 19, &[away(0x80, "", 0, 1000, 1000, &[0x11, 1, 46])]);
    set(21, 1, 19, &[away(0x80, "", 1, 0, 0, &[0x11, 1, 47])]);
    let mut packed = away(0x80, "", 0, 512, 512, &[0x11, 1, 46]);
    packed[12] = 1;
    set(22, 1, 0, &[facts.clone(), packed]);
    set(23, 1, 0, &[facts.clone(), here(0xC0, "", &[0x17, 0, 0, 0x80]), here(0x80, "", b"not me")]);
    for (sector, all) in [(42, [(18, 3, false, "deleted")]), (44, [(22, 3, false, "\x1Bpacked")])] {
        let mut block = vec![0; 1024];
        put(&mut block, 0, b"INDX");
        block[16] = sector as u8 - 42;
        put(&mut block, 24, &places(&all, 0));
        // After the marks, that take 6 bytes.
        block.copy_within(40..900, 48);
        (block[24], block[28]) = (24, block[28] + 8);
        seal(&mut block, 40);
        put(&mut b, sector * SECTOR, &block);
    }
    for (sector, with) in [(50, b'a'), (51, b'b'), (40, b'c'), (46, b'd'), (47, b'e')] {
        b[sector * SECTOR..][..SECTOR].fill(with);
    }
    b
}

fn open(b: &[u8]) -> Option<Ntfs> {
    Ntfs::open(Volume::whole(disk::in_memory(b.to_vec())))
}

pub fn test() {
    let b = image();
    let Some(files) = open(&b) else { return kcheck!(false) };
    let is = |all: &[&str]| Ok(all.iter().map(|n| n.to_string()).collect::<Vec<_>>());
    kcheck!(names(&files, "") == is(&["Perché no.txt", "Sub", "parts"]));
    kcheck!(names(&files, "sub") == is(&["small", "?packed"]));
    let text = content(&files, "/PERCHÉ NO.txt");
    kcheck!(text.as_ref().is_ok_and(|t| t.len() == 1200 && t[1023] == b'b' && t[1024] == b'c'));
    // Up to where it was written, and not what was there before.
    kcheck!(text.is_ok_and(|t| t[511] == b'a' && t[1099] == b'c' && t[1100..].iter().all(|&c| c == 0)));
    kcheck!(content(&files, "sub/small") == Ok(b"hello".to_vec()));
    let parts = [[b'd'; 512], [b'e'; 512]].concat();
    kcheck!(content(&files, "parts").is_ok_and(|t| t == parts[..1000]));
    kcheck!(content(&files, "sub/?packed") == Err(Error::Unknown));
    kcheck!(content(&files, "$MFT") == Err(Error::NotFound) && content(&files, "Sub") == Err(Error::IsADirectory));

    let changed = |at: usize, value: &[u8]| {
        let mut b = b.clone();
        put(&mut b, at, value);
        open(&b)
    };
    // The name, sectors, clusters, more than there is, the table, records, the end.
    kcheck!([(3, b'n'), (12, 3), (13, 0), (13, 3), (13, 200), (13, 244), (40, 65), (40, 5), (48, 5), (48, 63), (55, 0xFF),
        (64, 0), (64, 0xF7), (64, 3), (64, 0x80), (510, 0)]
        .iter()
        .all(|&(at, value)| changed(at, &[value]).is_none()));

    let small = |at, value: &[u8]| changed(at, value).map(|f| content(&f, "sub/small"));
    // A sector that was not written, a record not in use, a directory, of somebody else, and
    // one that has had another file since.
    let r = place(18);
    kcheck!([(r + 510, 8), (r + 1022, 8), (r + 22, 0), (r + 22, 3), (r + 32, 9), (r + 16, 4), (r, b'f')]
        .iter()
        .all(|&(at, value)| small(at, &[value]) == Some(Err(Error::Broken))));
    // The attributes of a file: 72 bytes of facts, then the content.
    let data = r + 56 + 72;
    kcheck!(small(data + 16, &[4]) == Some(Ok(b"hell".to_vec())));
    kcheck!(small(data + 12, &[1]) == Some(Ok(b"hello".to_vec()))); // only a wish, in here
    kcheck!(small(data + 17, &[1]) == Some(Err(Error::Broken)) && small(data + 4, &[0]) == Some(Err(Error::Broken)));

    // The map of a file: the facts, the other content, and then its own.
    let data = place(16) + 56 + 72 + 48;
    let map = |at: usize, value: &[u8]| changed(data + at, value).map(|f| content(&f, "perché no.txt").map(|t| t.len()));
    kcheck!(map(64, &[0x11, 3, 60]) == Some(Ok(1200)));
    // Outside: after the end, before the start, too short, of no length, too long a number.
    kcheck!([&[0x11, 3, 61][..], &[0x11, 3, 0xF0], &[0x11, 1, 50, 0], &[0x11, 0, 50, 0x11, 3, 0], &[0x19, 3, 0, 0, 0, 0, 0, 0, 0, 0, 50], &[0x11, 0xFE, 50], &[0x31]]
        .iter()
        .all(|v| map(64, v) == Some(Err(Error::Broken))));
    // Written more than there is, larger than its map, encrypted, not from the start.
    kcheck!(map(57, &[5]) == Some(Err(Error::Broken)) && map(49, &[7]) == Some(Err(Error::Broken)));
    kcheck!(map(13, &[0x40]) == Some(Err(Error::Unknown)) && map(16, &[1]) == Some(Err(Error::Broken)));
    // Zeroes that nobody has written, and as many as a number can say.
    let holes = changed(data + 64, &[0x01, 3, 0]).map(|f| content(&f, "perché no.txt"));
    kcheck!(holes == Some(Ok(vec![0; 1200])));
    kcheck!(map(64, &[0x08, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F]) == Some(Err(Error::Broken)));

    // A part that is of another file, and one that is missing.
    let parts = |at, value| changed(at, &[value]).map(|f| content(&f, "parts").is_err());
    kcheck!(parts(place(21) + 32, 18) == Some(true) && parts(place(19) + 56 + 72 + 24 + 32 + 8, 2) == Some(true));

    // One in the middle: the third is there, and says that it is the third.
    let mut gap = b.clone();
    gap[place(21) + 56 + 16] = 2;
    gap[place(19) + 56 + 72 + 24 + 32 + 8] = 2;
    kcheck!(open(&gap).map(|f| content(&f, "parts")) == Some(Err(Error::Broken)));

    // The same part twice, with nothing in it.
    let mut twice = b.clone();
    put(&mut twice, place(20), &record(1, 19, &[away(0x80, "", 0, 0, 0, &[])]));
    twice[place(19) + 56 + 72 + 24 + 32 + 8] = 0;
    twice[place(19) + 56 + 72 + 24 + 32 + 16] = 20;
    kcheck!(open(&twice).map(|f| content(&f, "parts")) == Some(Err(Error::Broken)));

    // A block of an index that is another one, one more than those in use, not written.
    let sub = |at, value| changed(at, &[value]).map(|f| names(&f, "sub"));
    kcheck!(sub(44 * SECTOR + 16, 0) == Some(Err(Error::Broken)));
    let blocks = place(17) + 56 + 72 + here(0x90, "$I30", &[&[0; 16], &places(&[(18, 3, false, "small")], 1)[..]].concat()).len();
    kcheck!(b[blocks] == 0xA0 && sub(blocks + 49, 0x80) == Some(Err(Error::Broken)));
    kcheck!(sub(blocks + 57, 4) == Some(Err(Error::Broken)));

    // A directory that is another name of something, and one that somebody only follows.
    let marked = |kind: &[u8]| {
        let mut b = b.clone();
        let parts = [vec![0; 16], places(&[(18, 3, false, "small")], 0)].concat();
        put(&mut b, place(17), &record(3, 0, &[here(0x90, "$I30", &parts), here(0xC0, "", kind)]));
        open(&b).map(|f| names(&f, "sub"))
    };
    kcheck!(marked(&[3, 0, 0, 0xA0]) == Some(Err(Error::Unknown)));
    kcheck!(marked(&[0x1A, 0, 0, 0x90]) == Some(is(&["small"])));

    // The table of the records in two parts, the second told by a record in the first. And
    // one larger than its map, or not written up to the end.
    let table = |size: u16, written: u16| {
        let mut b = b.clone();
        let mut entry = [[0; 32]; 2];
        for (e, from, number) in [(0, 0, 0), (1, 12, 1)] {
            let e = &mut entry[e];
            (e[0], e[4], e[7], e[8], e[16]) = (0x80, 32, 26, from, number);
        }
        let first = away(0x80, "", 0, size, written, &[0x11, 12, 4]);
        put(&mut b, place(0), &record(1, 0, &[here(0x20, "", entry.as_flattened()), first]));
        let second = away(0x80, "", 12, 0, 0, &[0x01, 20, 0x11, 16, 20]);
        put(&mut b, place(1), &record(1, 0, &[second]));
        open(&b).map(|f| content(&f, "parts").map(|t| t.len()))
    };
    kcheck!(table(24 << 10, 24 << 10) == Some(Ok(1000)) && table(25 << 10, 24 << 10).is_none());
    kcheck!(table(24 << 10, 21 << 10) == Some(Err(Error::Broken)));

    // Two names that differ only in upper and lower case.
    let mut twins = b.clone();
    let both = [vec![0; 16], places(&[(18, 0, false, "Twin"), (19, 0, false, "twin")], 0)].concat();
    put(&mut twins, place(5), &record(3, 0, &[here(0x90, "$I30", &both)]));
    let twin = |name: &str| open(&twins).map(|f| content(&f, name).map(|t| t.len()));
    kcheck!(twin("Twin") == Some(Ok(5)) && twin("twin") == Some(Ok(1000)) && twin("TWIN") == Some(Ok(5)));

    // What is kept elsewhere: its name, and not what is there in its place.
    let elsewhere = |number: u8, name: &str| {
        let mut b = b.clone();
        let at = 44 * SECTOR + 48;
        (b[at], b[at + 75]) = (number, 0);
        open(&b).map(|f| content(&f, name))
    };
    kcheck!(elsewhere(23, "sub/?packed") == Some(Err(Error::Unknown)));

    // Any word turned into garbage: the answer does not matter, coming back does.
    let mut answers = 0;
    let records = [0, 5, 16, 17, 19, 21, 23].map(place);
    for at in (8..80).chain(records.into_iter().flat_map(|r| r..r + 400)).chain(44 * SECTOR..45 * SECTOR).step_by(4) {
        for garbage in [0u32, 1, 0x7FFF_FFFF, u32::MAX] {
            if let Some(f) = changed(at, &garbage.to_le_bytes()) {
                let _ = names(&f, "");
                let _ = ["sub/small", "sub/?packed", "perché no.txt", "parts"].map(|n| content(&f, n));
                answers += 1;
            }
        }
    }
    kcheck!(answers > 1000);
}
