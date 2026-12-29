// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// files.rs — what every file system offers, whatever its format.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use crate::disk;
use crate::volume::Volume;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Error {
    Disk(disk::Error),
    /// It contradicts itself.
    Broken,
    /// It is fine, but nobody has taught us.
    Unknown,
    NotFound,
    NotADirectory,
    IsADirectory,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Error::Disk(disk::Error::Silent) => "the disk does not answer",
            Error::Disk(_) => "the disk cannot read it",
            Error::Broken => "the file system is damaged here",
            Error::Unknown => "it is kept in a way that cannot be read yet",
            Error::NotFound => "there is no such file",
            Error::NotADirectory => "that is a file",
            Error::IsADirectory => "that is a directory",
        })
    }
}

impl From<disk::Error> for Error {
    fn from(e: disk::Error) -> Self {
        Error::Disk(e)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub name: String,
    /// The one for those who only know eleven characters. Empty: it has none.
    pub short: String,
    pub is_directory: bool,
    pub size: u64,
    /// Up to where somebody has written: past this there are zeroes, whatever the disk says.
    pub written: u64,
    /// Where it starts, in the way of its file system.
    pub first: u64,
    /// All in one piece, and nobody has written down which.
    pub contiguous: bool,
}

pub trait Files: Send + Sync {
    fn format(&self) -> &'static str;
    fn volume(&self) -> &Volume;
    fn root(&self) -> Entry;
    /// Everything in a directory, until `each` says that it is enough.
    fn entries(&self, directory: &Entry, each: &mut dyn FnMut(Entry) -> bool) -> Result<(), Error>;
    /// The content of a file, a piece at a time, until `each` says that it is enough.
    fn content(&self, file: &Entry, each: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), Error>;
}

/// Whatever is on a disk must not be able to give orders to a terminal, nor to turn the
/// way it writes and pass for something else.
pub fn printable(c: char) -> char {
    let turns = matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    if c.is_control() || turns { '?' } else { c }
}

impl dyn Files + '_ {
    /// What a path leads to; no path at all is the root. Upper and lower case are alike.
    pub fn find(&self, path: &str) -> Result<Entry, Error> {
        let mut way = vec![self.root()];
        for name in path.split(['/', '\\']).filter(|n| !matches!(*n, "" | ".")) {
            let here = way.last().expect("the root is always there");
            if name == ".." && here.is_directory {
                way.truncate((way.len() - 1).max(1));
                continue;
            }
            let wanted = name.to_lowercase();
            let mut found = None;
            self.list(here, &mut |e| {
                // Some disks have two names that differ only in this: the exact one wins.
                let exact = e.name == name;
                let alike = || e.name.to_lowercase() == wanted || e.short.to_lowercase() == wanted;
                if exact || found.is_none() && alike() {
                    found = Some(e);
                }
                !exact
            })?;
            way.push(found.ok_or(Error::NotFound)?);
        }
        Ok(way.pop().expect("the root is always there"))
    }

    pub fn list(&self, directory: &Entry, each: &mut dyn FnMut(Entry) -> bool) -> Result<(), Error> {
        if !directory.is_directory {
            return Err(Error::NotADirectory);
        }
        self.entries(directory, each)
    }

    pub fn read(&self, file: &Entry, each: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), Error> {
        if file.is_directory {
            return Err(Error::IsADirectory);
        }
        self.content(file, each)
    }
}

// For the tests of the file systems.

pub fn content(files: &dyn Files, path: &str) -> Result<Vec<u8>, Error> {
    let mut all = Vec::new();
    files.read(&files.find(path)?, &mut |piece| {
        all.extend_from_slice(piece);
        true
    })?;
    Ok(all)
}

pub fn names(files: &dyn Files, path: &str) -> Result<Vec<String>, Error> {
    let mut all = Vec::new();
    files.list(&files.find(path)?, &mut |e| {
        all.push(e.name);
        true
    })?;
    Ok(all)
}
