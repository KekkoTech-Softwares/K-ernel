// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// nvme.rs — disks made of flash that sit straight on the bus.
//
// Commands go in a ring in memory and answers come back in another. There are two pairs:
// one to talk to the controller, one to read. One command at a time in each.

use alloc::boxed::Box;

use crate::device::{Dma, Registers, wait};
use crate::disk::{CHUNK, Disk, Driver, Error, Identity};
use crate::ktest::kcheck;
use crate::pci;

const CAP: u64 = 0x00;
const CC: u64 = 0x14;
const CSTS: u64 = 0x1C;
const AQA: u64 = 0x24;
const ASQ: u64 = 0x28;
const ACQ: u64 = 0x30;
const DOORBELLS: u64 = 0x1000;

/// Commands in each ring. All rings are shorter than a frame.
const ENTRIES: u32 = 16;
const COMMAND: usize = 64;
const ANSWER: usize = 16;

// The frames of the controller's memory: for each pair commands, then answers.
const DATA: usize = 4 * 0x1000;
const FRAMES: usize = 5;

const ADMIN: usize = 0;
const READS: usize = 1;

const CREATE_COMMANDS: u32 = 0x01;
const READ: u32 = 0x02;
const CREATE_ANSWERS: u32 = 0x05;
const IDENTIFY: u32 = 0x06;

struct Controller {
    registers: Registers,
    memory: Dma,
    /// Bytes from a doorbell to the next.
    stride: u64,
    /// For each pair: where the next command goes, which is also where its answer comes.
    next: [u32; 2],
    /// The value of the bit that marks an answer as new. It flips at every lap.
    phase: [bool; 2],
    number: u16,
    /// It stopped answering: what is in the rings can no longer be trusted.
    dead: bool,
}

impl Controller {
    fn commands(pair: usize) -> usize {
        pair * 0x2000
    }

    fn answers(pair: usize) -> usize {
        pair * 0x2000 + 0x1000
    }

    /// Runs one command. What it reads ends up at DATA.
    fn run(&mut self, pair: usize, code: u32, namespace: u32, address: u64, rest: [u32; 3]) -> Result<(), Error> {
        if self.dead {
            return Err(Error::Silent);
        }
        let slot = self.next[pair];
        self.number = self.number.wrapping_add(1);
        let at = Self::commands(pair) + slot as usize * COMMAND;
        let mut words = [0; COMMAND / 4];
        words[0] = code | (self.number as u32) << 16;
        words[1] = namespace;
        words[6] = address as u32;
        words[7] = (address >> 32) as u32;
        words[10..13].copy_from_slice(&rest);
        words.iter().enumerate().for_each(|(i, &w)| self.memory.write(at + 4 * i, w));

        self.next[pair] = (slot + 1) % ENTRIES;
        let doorbell = DOORBELLS + 2 * pair as u64 * self.stride;
        self.registers.write(doorbell, self.next[pair]);

        let status = Self::answers(pair) + slot as usize * ANSWER + 12;
        let is_new = || (self.memory.read(status) >> 16 & 1 != 0) == self.phase[pair];
        if !wait(1000, is_new) {
            self.dead = true;
            return Err(Error::Silent);
        }
        let answer = self.memory.read(status);
        if self.next[pair] == 0 {
            self.phase[pair] = !self.phase[pair];
        }
        self.registers.write(doorbell + self.stride, self.next[pair]);
        if answer as u16 != self.number {
            self.dead = true; // an answer to something else
            return Err(Error::Failed);
        }
        if answer >> 17 == 0 { Ok(()) } else { Err(Error::Failed) }
    }

    fn start(device: &pci::Device, registers: Registers) -> Option<Self> {
        let cap = registers.read64(CAP);
        let stride = 4 << (cap >> 32 & 0xF);
        let patience = (cap >> 24 & 0xFF) * 50 + 50; // it says it in half seconds
        let small_pages = cap >> 48 & 0xF == 0;
        if !small_pages || (cap & 0xFFFF) + 1 < ENTRIES as u64 || registers.len() < DOORBELLS + 4 * stride {
            return None;
        }
        // Off, whatever the firmware was doing with it.
        registers.write(CC, registers.read(CC) & !1);
        if !wait(patience, || registers.read(CSTS) & 1 == 0) {
            return None;
        }
        device.allow_dma();
        let memory = Dma::new(FRAMES, u64::MAX)?;
        registers.write(AQA, (ENTRIES - 1) << 16 | (ENTRIES - 1));
        registers.write64(ASQ, memory.phys(Self::commands(ADMIN)));
        registers.write64(ACQ, memory.phys(Self::answers(ADMIN)));
        // On; commands of 2^6 bytes, answers of 2^4.
        registers.write(CC, 4 << 20 | 6 << 16 | 1);
        // Bit 0: ready. Bit 1: it gave up.
        if !wait(patience, || registers.read(CSTS) & 3 != 0) || registers.read(CSTS) & 3 != 1 {
            return None;
        }
        let mut c = Controller {
            registers, memory, stride, next: [0; 2], phase: [true; 2], number: 0, dead: false,
        };
        // Number 1, in one piece, and the answers without an interrupt.
        let ring = (ENTRIES - 1) << 16 | READS as u32;
        let (commands, answers) = (Self::commands(READS), Self::answers(READS));
        let (commands, answers) = (c.memory.phys(commands), c.memory.phys(answers));
        c.run(ADMIN, CREATE_ANSWERS, 0, answers, [ring, 1, 0]).ok()?;
        c.run(ADMIN, CREATE_COMMANDS, 0, commands, [ring, 1 << 16 | 1, 0]).ok()?;
        Some(c)
    }

    /// A page about something: 0 a namespace, 1 the controller, 2 which namespaces.
    fn ask(&mut self, what: u32, namespace: u32) -> Option<[u8; 4096]> {
        self.run(ADMIN, IDENTIFY, namespace, self.memory.phys(DATA), [what, 0, 0]).ok()?;
        let mut page = [0; 4096];
        self.memory.copy(DATA, &mut page);
        Some(page)
    }
}

/// How many sectors, and how large, out of the page about a namespace.
fn shape(page: &[u8; 4096]) -> Option<(u64, usize)> {
    let sectors = u64::from_le_bytes(*page.first_chunk()?);
    let format = 128 + 4 * (page[26] as usize & 0xF);
    let (extra, size) = (&page[format..format + 2], page[format + 2]);
    // Bytes added to each sector would end up in the middle of the data.
    (extra == [0, 0] && size < 16).then(|| (sectors, 1 << size))
}

struct Nvme {
    controller: Controller,
    namespace: u32,
    sector: usize,
}

impl Driver for Nvme {
    fn read(&mut self, sector: u64, into: &mut [u8]) -> Result<(), Error> {
        assert!(into.len() <= CHUNK);
        let count = (into.len() / self.sector) as u32;
        let c = &mut self.controller;
        let rest = [sector as u32, (sector >> 32) as u32, count - 1];
        c.run(READS, READ, self.namespace, c.memory.phys(DATA), rest)?;
        c.memory.copy(DATA, into);
        Ok(())
    }
}

/// The disk behind this controller.
// ponytail: the first namespace. The others, when somebody has a disk with more than one.
pub fn start(device: &pci::Device) -> Option<Disk> {
    device.quiet();
    let disk = (|| {
        let registers = device.registers(0).filter(|r| r.len() >= 0x1000)?;
        let mut controller = Controller::start(device, registers)?;
        let about = controller.ask(1, 0)?;
        let namespace = u32::from_le_bytes(*controller.ask(2, 0)?.first_chunk()?);
        if namespace == 0 {
            return None;
        }
        let (sectors, sector) = shape(&controller.ask(0, namespace)?)?;
        let id = Identity::new(&about[24..64], sectors, sector)?;
        Some(Disk::new("NVMe", id, Box::new(Nvme { controller, namespace, sector })))
    })();
    if disk.is_none() {
        device.quiet();
    }
    disk
}

pub fn test() {
    let mut page = [0u8; 4096];
    page[..8].copy_from_slice(&[0, 0, 2, 0, 0, 0, 0, 0]);
    page[130] = 9;
    kcheck!(shape(&page) == Some((131072, 512)));
    page[26] = 0x11; // the second format
    page[134] = 12;
    kcheck!(shape(&page) == Some((131072, 4096)));
    page[132] = 8;
    kcheck!(shape(&page).is_none());
    kcheck!(shape(&[0xFF; 4096]).is_none());
}
