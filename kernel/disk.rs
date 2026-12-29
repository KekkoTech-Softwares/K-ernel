// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// disk.rs — the disks of the machine, whatever they are attached to.
//
// Read only: no driver knows how to write yet.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::ktest::kcheck;
use crate::lock::Lock;
use crate::{ahci, nvme, pci, task};

/// The most a driver is asked for at once.
pub const CHUNK: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Error {
    /// Past the end, or not a whole number of sectors.
    BadRange,
    /// The disk says it cannot.
    Failed,
    /// It says nothing.
    Silent,
}

pub trait Driver: Send {
    /// Fills `into`, a whole number of sectors and at most CHUNK bytes. The sectors exist.
    fn read(&mut self, sector: u64, into: &mut [u8]) -> Result<(), Error>;
}

/// What a disk says of itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Identity {
    pub model: String,
    pub sectors: u64,
    /// Bytes in each.
    pub sector: usize,
}

pub struct Disk {
    /// How it is attached.
    pub bus: &'static str,
    pub identity: Identity,
    /// Not here while somebody is using it: a disk takes its time, and waiting with the
    /// lock would keep interrupts off.
    driver: Lock<Option<Box<dyn Driver>>>,
}

static DISKS: Lock<Vec<Arc<Disk>>> = Lock::new(Vec::new());

impl Identity {
    /// None: numbers that make no sense, and nobody should trust.
    pub fn new(model: &[u8], sectors: u64, sector: usize) -> Option<Self> {
        let printable = model.iter().map(|&c| if matches!(c, b' '..=b'~') { c as char } else { ' ' });
        let model = printable.collect::<String>().trim().into();
        let sane = matches!(sector, 512 | 1024 | 2048 | 4096)
            && sectors > 0
            && sectors.checked_mul(sector as u64).is_some();
        sane.then_some(Identity { model, sectors, sector })
    }

    pub fn bytes(&self) -> u64 {
        self.sectors * self.sector as u64 // checked by new()
    }

    /// Do `len` bytes from `sector` on make sense?
    fn check(&self, sector: u64, len: usize) -> Result<(), Error> {
        let count = (len / self.sector) as u64;
        let end = sector.checked_add(count).ok_or(Error::BadRange)?;
        let whole = len > 0 && len.is_multiple_of(self.sector);
        if whole && end <= self.sectors { Ok(()) } else { Err(Error::BadRange) }
    }
}

impl Disk {
    pub fn new(bus: &'static str, identity: Identity, driver: Box<dyn Driver>) -> Self {
        Disk { bus, identity, driver: Lock::new(Some(driver)) }
    }

    /// Not in an interrupt handler.
    pub fn read(&self, sector: u64, into: &mut [u8]) -> Result<(), Error> {
        self.identity.check(sector, into.len())?;
        let mut driver = loop {
            match self.driver.with(|d| d.take()) {
                Some(driver) => break driver,
                None => task::sleep(1),
            }
        };
        let step = (CHUNK / self.identity.sector) as u64;
        let result = into
            .chunks_mut(CHUNK)
            .zip((sector..).step_by(step as usize))
            .try_for_each(|(part, sector)| driver.read(sector, part));
        self.driver.with(|d| *d = Some(driver));
        result
    }
}

/// Looks for them. Once, when there are tasks and the timer.
pub fn init() {
    for device in pci::scan() {
        match device.class {
            0x01_06_01 => ahci::start(&device).into_iter().for_each(add),
            0x01_08_02 => nvme::start(&device).into_iter().for_each(add),
            _ => {}
        }
    }
}

fn add(disk: Disk) {
    let disk = Arc::new(disk);
    DISKS.with(|d| d.push(disk));
}

pub fn list() -> Vec<Arc<Disk>> {
    DISKS.with(|d| d.clone())
}

/// One made of memory, for the tests of what is on top.
pub fn in_memory(content: Vec<u8>) -> Arc<Disk> {
    struct Memory(Vec<u8>);
    impl Driver for Memory {
        fn read(&mut self, sector: u64, into: &mut [u8]) -> Result<(), Error> {
            into.copy_from_slice(&self.0[sector as usize * 512..][..into.len()]);
            Ok(())
        }
    }
    let id = Identity::new(b"memory", content.len() as u64 / 512, 512).expect("no sectors");
    Arc::new(Disk::new("RAM", id, Box::new(Memory(content))))
}

pub fn test() {
    let id = Identity::new(b"  A\0disk  ", 100, 512);
    kcheck!(id.as_ref().is_some_and(|i| i.model == "A disk" && i.bytes() == 51200));
    kcheck!(id.as_ref().is_some_and(|i| i.check(99, 512).is_ok() && i.check(0, 51200).is_ok()));
    kcheck!(id.as_ref().is_some_and(|i| {
        [(100, 512), (99, 1024), (u64::MAX, 512), (0, 0), (0, 100), (0, 513)]
            .iter()
            .all(|&(at, len)| i.check(at, len) == Err(Error::BadRange))
    }));
    kcheck!(Identity::new(b"x", 0, 512).is_none() && Identity::new(b"x", 1, 520).is_none());
    kcheck!(Identity::new(b"x", u64::MAX, 512).is_none() && Identity::new(b"x", 1, 0).is_none());
}

/// On the disks that are there, if any: they need the timer.
pub fn test_live() {
    for disk in list() {
        let (id, mut a, mut b) = (&disk.identity, alloc::vec![0; 8192], alloc::vec![1; 8192]);
        kcheck!(disk.read(0, &mut a[..id.sector]).is_ok());
        kcheck!(disk.read(id.sectors - 1, &mut a[..id.sector]).is_ok());
        kcheck!(disk.read(id.sectors, &mut a[..id.sector]) == Err(Error::BadRange));
        // More commands than any ring has places for: twice around.
        kcheck!((0..40).all(|i| disk.read(i % id.sectors, &mut a[..id.sector]).is_ok()));
        // The same bytes in one go and a sector at a time.
        if id.bytes() >= 8192 {
            kcheck!(disk.read(0, &mut a).is_ok());
            kcheck!(b.chunks_mut(id.sector).zip(0..).all(|(part, i)| disk.read(i, part).is_ok()));
            kcheck!(a == b);
        }
    }
}
