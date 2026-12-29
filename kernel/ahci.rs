// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// ahci.rs — SATA disks, behind the controller of nearly every PC that has some.
//
// Each port has a list of 32 commands in memory; we use the first, one at a time. The
// names of the registers are those of the AHCI 1.3.1 specification.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::arch;
use crate::device::{Dma, Registers, wait};
use crate::disk::{CHUNK, Disk, Driver, Error, Identity};
use crate::ktest::kcheck;
use crate::pci;

const CAP: u64 = 0x00;
const GHC: u64 = 0x04;
const PI: u64 = 0x0C;
const CAP2: u64 = 0x24;
const BOHC: u64 = 0x28;

const AHCI: u32 = 1 << 31;

// Of each port, from 0x100 + 0x80 * port.
const CLB: u64 = 0x00;
const FB: u64 = 0x08;
const IS: u64 = 0x10;
const IE: u64 = 0x14;
const CMD: u64 = 0x18;
const TFD: u64 = 0x20;
const SIG: u64 = 0x24;
const SSTS: u64 = 0x28;
const SCTL: u64 = 0x2C;
const SERR: u64 = 0x30;
const CI: u64 = 0x38;

const START: u32 = 1 << 0;
const SPIN_UP: u32 = 1 << 1;
const POWER: u32 = 1 << 2;
const RECEIVE: u32 = 1 << 4;
const RECEIVING: u32 = 1 << 14;
const RUNNING: u32 = 1 << 15;
/// Busy, or waiting to pass data.
const NOT_READY: u32 = 0x88;
/// The disk's error bit, and the one for a fault.
const FAILED: u32 = 0x21;
/// Interface and memory errors, and the disk's own.
const ERRORS: u32 = 0b1111 << 27;
const IS_DISK: u32 = 0x0000_0101;

const IDENTIFY: u8 = 0xEC;
const READ_DMA_EXT: u8 = 0x25;

// In the first frame of the port's memory; the second is for the data.
const RECEIVED: usize = 0x400;
const TABLE: usize = 0x500;
const REGIONS: usize = TABLE + 0x80;
const DATA: usize = 0x1000;

#[derive(Clone)]
struct Port {
    hba: Arc<Registers>,
    base: u64,
}

/// The first bytes of a command, as they go down the cable.
fn command(code: u8, sector: u64, count: u16) -> [u32; 5] {
    let s = sector.to_le_bytes();
    let c = count.to_le_bytes();
    // 0x27: from us to the disk. 0x80: a command. 0x40: the sector is a plain number.
    [
        u32::from_le_bytes([0x27, 0x80, code, 0]),
        u32::from_le_bytes([s[0], s[1], s[2], 0x40]),
        u32::from_le_bytes([s[3], s[4], s[5], 0]),
        u32::from_le_bytes([c[0], c[1], 0, 0]),
        0,
    ]
}

/// The answer to IDENTIFY: 256 words.
fn identity(b: &[u8; 512]) -> Option<Identity> {
    let word = |i: usize| u16::from_le_bytes([b[2 * i], b[2 * i + 1]]);
    let number = |i: usize, words: usize| (0..words).fold(0u64, |n, k| n | (word(i + k) as u64) << (16 * k));
    // Sectors in 48 bits. The ones without are over twenty years old.
    if word(83) & 0xC400 != 0x4400 {
        return None;
    }
    let large = word(106) & 0xD000 == 0x5000;
    let sector = if large { number(117, 2) as usize * 2 } else { 512 };
    // Two letters in each word, the first in the upper half.
    let model: Vec<u8> = (27..47).flat_map(|i| word(i).to_be_bytes()).collect();
    Identity::new(&model, number(100, 4).min(1 << 48), sector)
}

impl Port {
    fn read(&self, register: u64) -> u32 {
        self.hba.read(self.base + register)
    }

    fn write(&self, register: u64, value: u32) {
        self.hba.write(self.base + register, value);
    }

    fn is_connected(&self) -> bool {
        self.read(SSTS) & 0xF == 3
    }

    /// From here on it leaves memory alone. False: it goes on, there is no telling where.
    fn stop(&self) -> bool {
        self.write(CMD, self.read(CMD) & !START);
        if !wait(50, || self.read(CMD) & RUNNING == 0) {
            return false; // and the rest must not be touched
        }
        self.write(CMD, self.read(CMD) & !RECEIVE);
        wait(50, || self.read(CMD) & RECEIVING == 0)
    }

    fn start(&self) -> bool {
        self.write(SERR, u32::MAX);
        self.write(IS, u32::MAX);
        self.write(CMD, self.read(CMD) | RECEIVE);
        // A disk may still be spinning up.
        let ready = wait(1000, || self.read(TFD) & NOT_READY == 0);
        if ready {
            self.write(CMD, self.read(CMD) | START);
        }
        ready
    }

    /// After a command went wrong. False: there is nothing more to do.
    fn recover(&self) -> bool {
        if !self.stop() {
            return false;
        }
        if self.read(TFD) & NOT_READY != 0 {
            // Still at it: the cable goes down for a while, and the disk starts over.
            let control = self.read(SCTL) & !0xF;
            self.write(SCTL, control | 1);
            wait(1, || false);
            self.write(SCTL, control);
            if !wait(100, || self.is_connected()) {
                return false;
            }
        }
        self.start()
    }
}

struct Sata {
    port: Port,
    memory: Dma,
    sector: usize,
    /// It may still be using the memory: a late answer would pass for another one.
    dead: bool,
}

impl Sata {
    /// Leaves `len` bytes at DATA.
    fn run(&mut self, fis: [u32; 5], len: usize) -> Result<(), Error> {
        if self.dead {
            return Err(Error::Silent);
        }
        let (m, port) = (&self.memory, &self.port);
        fis.iter().enumerate().for_each(|(i, &word)| m.write(TABLE + 4 * i, word));
        let data = m.phys(DATA);
        m.write(REGIONS, data as u32);
        m.write(REGIONS + 4, (data >> 32) as u32);
        m.write(REGIONS + 12, len as u32 - 1);
        // Five words of command, one region.
        m.write(0, 5 | 1 << 16);
        m.write(4, 0);
        m.write(8, m.phys(TABLE) as u32);
        m.write(12, (m.phys(TABLE) >> 32) as u32);

        port.write(IS, u32::MAX);
        port.write(CI, 1);
        let answered = wait(1000, || port.read(CI) & 1 == 0 || port.read(IS) & ERRORS != 0);
        let failed = port.read(IS) & ERRORS != 0 || port.read(TFD) & FAILED != 0;
        arch::device_barrier(); // how much it wrote, not how much it had written before
        if answered && !failed && m.read(4) as usize == len {
            return Ok(());
        }
        self.dead = !port.recover();
        Err(if answered { Error::Failed } else { Error::Silent })
    }

    /// Finds out if there is a disk here, and which. The port is stopped.
    fn identify(&mut self) -> Option<Identity> {
        let port = &self.port;
        port.write(IE, 0);
        for (register, offset) in [(CLB, 0), (FB, RECEIVED)] {
            port.hba.write64(port.base + register, self.memory.phys(offset));
        }
        if !port.start() || port.read(SIG) != IS_DISK {
            return None;
        }
        self.run(command(IDENTIFY, 0, 0), 512).ok()?;
        let mut answer = [0; 512];
        self.memory.copy(DATA, &mut answer);
        identity(&answer)
    }
}

impl Driver for Sata {
    fn read(&mut self, sector: u64, into: &mut [u8]) -> Result<(), Error> {
        assert!(into.len() <= CHUNK);
        let count = (into.len() / self.sector) as u16;
        self.run(command(READ_DMA_EXT, sector, count), into.len())?;
        self.memory.copy(DATA, into);
        Ok(())
    }
}

/// The disks behind this controller.
pub fn start(device: &pci::Device) -> Vec<Disk> {
    device.quiet();
    let Some(hba) = device.registers(5).filter(|r| r.len() >= 0x100) else { return Vec::new() };
    let hba = Arc::new(hba);

    // The firmware may be using it, and there is a way to ask it to stop.
    if hba.read(CAP2) & 1 != 0 {
        hba.write(BOHC, hba.read(BOHC) | 1 << 1);
        wait(200, || hba.read(BOHC) & (1 | 1 << 4) == 0);
    }
    hba.write(GHC, AHCI); // and no interrupts
    let reach = if hba.read(CAP) >> 31 != 0 { u64::MAX } else { 1 << 32 };

    let ports: Vec<Port> = (0..32)
        .filter(|p| hba.read(PI) & 1 << p != 0)
        .map(|p| Port { hba: hba.clone(), base: 0x100 + 0x80 * p })
        .filter(|p| p.base + 0x80 <= hba.len())
        .collect();
    // All of them, disk or not: they know addresses of the firmware's.
    let mut patience = 10;
    if !ports.iter().fold(true, |all, p| p.stop() && all) {
        hba.write(GHC, AHCI | 1);
        if !wait(100, || hba.read(GHC) & 1 == 0) {
            return Vec::new();
        }
        hba.write(GHC, AHCI);
        patience = 100;
    }
    device.allow_dma();
    for p in &ports {
        p.write(CMD, p.read(CMD) | SPIN_UP | POWER);
    }
    // Time for the cables to come up, all together.
    wait(patience, || ports.iter().all(Port::is_connected));

    let mut disks = Vec::new();
    for port in ports.into_iter().filter(Port::is_connected) {
        let Some(memory) = Dma::new(2, reach) else { break };
        let mut disk = Sata { port, memory, sector: 512, dead: false };
        if let Some(id) = disk.identify() {
            disk.sector = id.sector;
            disks.push(Disk::new("SATA", id, Box::new(disk)));
        } else {
            disk.port.stop(); // if it does not, its memory is never given back anyway
        }
    }
    disks
}

pub fn test() {
    let words = command(READ_DMA_EXT, 0x0605_0403_0201, 0x0807);
    kcheck!(words == [0x0025_8027, 0x4003_0201, 0x0006_0504, 0x0000_0807, 0]);

    let mut b = [0u8; 512];
    b[54..60].copy_from_slice(b"iDks1 ");
    b[167] = 0x44; // word 83
    b[200..206].copy_from_slice(&[0, 0, 1, 0, 0, 0]); // word 100: 65536
    kcheck!(identity(&b).is_some_and(|i| i.model == "Disk 1" && i.sectors == 65536 && i.sector == 512));
    b[213] = 0x50; // word 106: the size is in word 117
    b[234..238].copy_from_slice(&[0, 8, 0, 0]);
    kcheck!(identity(&b).is_some_and(|i| i.sector == 4096));
    b[235] = 0;
    kcheck!(identity(&b).is_none());
    b[213] = 0;
    b[167] = 0;
    kcheck!(identity(&b).is_none() && identity(&[0xFF; 512]).is_none());
}
