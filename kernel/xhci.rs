// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// xhci.rs — the controller behind the USB ports of every PC of the last ten years.
//
// Work goes in rings in memory, one for the controller and one for each endpoint of each
// device, in entries of four words (TRBs). What happened comes back in one more ring. The
// last bit of an entry says whose it is, and its meaning flips at every lap. The names
// are those of the xHCI 1.2 specification.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::arch;
use crate::device::{Dma, Registers, wait};
use crate::disk::{CHUNK, Error};
use crate::pci;

// From the start of the registers.
const HCSPARAMS1: u64 = 0x04;
const HCSPARAMS2: u64 = 0x08;
const HCCPARAMS1: u64 = 0x10;
const DBOFF: u64 = 0x14;
const RTSOFF: u64 = 0x18;

// From the operational ones on.
const USBCMD: u64 = 0x00;
const USBSTS: u64 = 0x04;
const PAGESIZE: u64 = 0x08;
const CRCR: u64 = 0x18;
const DCBAAP: u64 = 0x30;
const CONFIG: u64 = 0x38;
const PORTS: u64 = 0x400;

// From the runtime ones on: the first interrupter.
const ERSTSZ: u64 = 0x28;
const ERSTBA: u64 = 0x30;
const ERDP: u64 = 0x38;

const RUN: u32 = 1;
const RESET: u32 = 1 << 1;
const HALTED: u32 = 1;
const NOT_READY: u32 = 1 << 11;

// Of a port.
const CONNECTED: u32 = 1;
const ENABLED: u32 = 1 << 1;
const PORT_RESET: u32 = 1 << 4;
const POWER: u32 = 1 << 9;
const WAS_RESET: u32 = 1 << 21;
/// What has changed: writing a one makes it forget.
const CHANGES: u32 = 0x7F << 17;
/// What can be written back as it was read. ENABLED is not in here: a one turns it off.
const KEEP: u32 = POWER | 3 << 14 | 7 << 25;

// Kinds of entry.
const NORMAL: u32 = 1;
const SETUP: u32 = 2;
const DATA: u32 = 3;
const STATUS: u32 = 4;
const LINK: u32 = 6;
const ENABLE_SLOT: u32 = 9;
const DISABLE_SLOT: u32 = 10;
const ADDRESS_DEVICE: u32 = 11;
const CONFIGURE_ENDPOINT: u32 = 12;
const EVALUATE_CONTEXT: u32 = 13;
const RESET_ENDPOINT: u32 = 14;
const STOP_ENDPOINT: u32 = 15;
const SET_DEQUEUE: u32 = 16;
const TRANSFER_EVENT: u32 = 32;
const COMMAND_EVENT: u32 = 33;

const TELL: u32 = 1 << 5; // an event when it is done
const TELL_SHORT: u32 = 1 << 2; // and also when there was less than asked
const INLINE: u32 = 1 << 6;
const INWARDS: u32 = 1 << 16;

const DONE: u32 = 1;
const SHORT: u32 = 13;
/// The ring of the commands is still, after an abort. It names the next entry, that is not
/// done at all.
const RING_STOPPED: u32 = 24;
/// We stopped it ourselves: three ways to say it.
const STOPPED: core::ops::RangeInclusive<u32> = 26..=28;

const PAGE: usize = 0x1000;
/// Entries in a ring, that takes a frame. The last one leads back to the first.
const ENTRIES: usize = 256;
const MOST_SLOTS: u32 = 32;

// The frames of the controller.
const SLOTS: usize = 0;
const COMMANDS: usize = PAGE;
const EVENTS: usize = 2 * PAGE;
const EVENT_TABLE: usize = 3 * PAGE;
const SPARE_LIST: usize = 4 * PAGE; // two
const FRAMES: usize = 6;

// The frames of a device.
const CONTEXT: usize = 0;
const INPUT: usize = PAGE;
const RINGS: usize = 2 * PAGE; // three: control, and one for each of two endpoints
const BUFFER: usize = 5 * PAGE;
/// What a keyboard says, apart from the rest: it can come at any time.
const REPORT: usize = 6 * PAGE;
const DEVICE_FRAMES: usize = 7;

pub const REPORT_LEN: usize = 8;

struct Ring {
    at: usize,
    next: usize,
    cycle: bool,
}

impl Ring {
    fn new(memory: &Dma, at: usize) -> Self {
        let link = at + (ENTRIES - 1) * 16;
        let start = memory.phys(at);
        memory.write(link, start as u32);
        memory.write(link + 4, (start >> 32) as u32);
        Ring { at, next: 0, cycle: true }
    }

    /// Where the next entry goes, with the bit that says how to read it.
    fn position(&self, memory: &Dma) -> u64 {
        memory.phys(self.at + self.next * 16) | self.cycle as u64
    }

    fn push(&mut self, memory: &Dma, parameter: u64, status: u32, control: u32) -> u64 {
        let at = self.at + self.next * 16;
        memory.write(at, parameter as u32);
        memory.write(at + 4, (parameter >> 32) as u32);
        memory.write(at + 8, status);
        arch::device_barrier(); // the rest is read only once this is there
        memory.write(at + 12, control | self.cycle as u32);
        self.next += 1;
        if self.next == ENTRIES - 1 {
            // 1 << 1: from there on the bit is the other one.
            memory.write(self.at + self.next * 16 + 12, LINK << 10 | 1 << 1 | self.cycle as u32);
            self.next = 0;
            self.cycle = !self.cycle;
        }
        memory.phys(at)
    }
}

/// What happened.
#[derive(Clone, Copy)]
struct Event {
    kind: u32,
    /// Which entry it is about.
    entry: u64,
    code: u32,
    /// Bytes that did not arrive.
    missing: u32,
    slot: u8,
    endpoint: usize,
}

/// One of the ways to talk to a device, besides the one they all have.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Endpoint {
    /// As the device calls it: a number, and bit 7 if it is inwards.
    pub address: u8,
    /// Talks when it has something to say, instead of when it is asked.
    pub interrupt: bool,
    pub packet: u16,
    pub interval: u8,
}

impl Endpoint {
    /// Its context, with a ring that goes on from there.
    fn words(&self, speed: u32, dequeue: u64) -> [u32; 5] {
        // Bulk or interrupt, outwards; inwards is four more.
        let kind = if self.interrupt { 3 } else { 2 } + 4 * (self.address as u32 >> 7);
        let packet = self.packet as u32;
        let (interval, load) = match self.interrupt {
            true => (interval(speed, self.interval) << 16, packet << 16 | packet),
            false => (0, CHUNK as u32),
        };
        [interval, 3 << 1 | kind << 3 | packet << 16, dequeue as u32, (dequeue >> 32) as u32, load]
    }

    /// Its place among the contexts of the device.
    fn index(&self) -> usize {
        (self.address as usize & 0xF) * 2 + (self.address >> 7) as usize
    }
}

struct Device {
    /// Never used again, unlike the slot: who still asks about a device that is gone must
    /// not get the answer of the one that took its place.
    id: u64,
    slot: u8,
    port: u32,
    speed: u32,
    memory: Dma,
    control: Ring,
    others: Vec<(Endpoint, Ring)>,
    /// Errors in a row, of one that talks when it wants.
    errors: u32,
    /// It may still be using its memory.
    dead: bool,
}

pub struct Controller {
    registers: Registers,
    memory: Dma,
    operational: u64,
    runtime: u64,
    doorbells: u64,
    ports: u32,
    slots: u32,
    /// Bytes in a context.
    context: usize,
    reach: u64,
    commands: Ring,
    /// The next event, and the bit that says that it is there.
    event: usize,
    event_cycle: bool,
    devices: Vec<Device>,
    /// What keyboards said and nobody has read yet.
    reports: VecDeque<(u64, [u8; REPORT_LEN])>,
    /// The keyboards whose last word was an error.
    stuck: Vec<u64>,
    last_id: u64,
    /// Whatever is being done, it ends by then.
    pub deadline: u64,
    /// It stopped answering.
    dead: bool,
}

/// The firmware may be using it, to make USB keyboards look like PS/2 ones.
fn take_over(registers: &Registers, params: u32) {
    let mut at = (params >> 16) as u64 * 4;
    for _ in 0..64 {
        if at == 0 || at + 8 > registers.len() {
            return;
        }
        let capability = registers.read(at);
        if capability & 0xFF == 1 {
            registers.write(at, capability | 1 << 24);
            wait(100, || registers.read(at) & 1 << 16 == 0);
            // Its interrupts, that only the firmware sees: off, and those pending forgotten.
            registers.write(at + 4, registers.read(at + 4) & 0x000E_1FEE | 7 << 29);
            return;
        }
        match capability >> 8 & 0xFF {
            0 => return,
            next => at += next as u64 * 4,
        }
    }
}

/// On the PCs of some years ago the ports are born attached to an older controller, and
/// this one, by Intel, has the switches: which can move, and which have.
fn take_ports(device: &pci::Device) {
    let by_intel = |d: &pci::Device| d.read_own(0) & 0xFFFF == 0x8086;
    if by_intel(device) && pci::scan().iter().any(|d| d.class == 0x0C_03_20 && by_intel(d)) {
        device.write_own(0xD8, device.read_own(0xDC));
        device.write_own(0xD0, device.read_own(0xD4));
    }
}

impl Controller {
    pub fn start(device: &pci::Device) -> Option<Self> {
        device.quiet();
        let r = device.registers(0).filter(|r| r.len() >= 0x1000)?;
        let operational = (r.read(0) & 0xFF) as u64;
        let (params1, params2, params) = (r.read(HCSPARAMS1), r.read(HCSPARAMS2), r.read(HCCPARAMS1));
        let (doorbells, runtime) = ((r.read(DBOFF) & !3) as u64, (r.read(RTSOFF) & !31) as u64);
        let ports = params1 >> 24;
        let slots = (params1 & 0xFF).min(MOST_SLOTS);
        let fits = operational.is_multiple_of(4)
            && operational + PORTS + 16 * ports as u64 <= r.len()
            && doorbells + 4 * (slots as u64 + 1) <= r.len()
            && runtime + 0x40 <= r.len();
        if !fits || slots == 0 || ports == 0 {
            return None;
        }
        take_over(&r, params);
        take_ports(device);

        let command = operational + USBCMD;
        let status = operational + USBSTS;
        if !wait(100, || r.read(status) & NOT_READY == 0) {
            return None;
        }
        r.write(command, r.read(command) & !RUN);
        if !wait(10, || r.read(status) & HALTED != 0) {
            return None;
        }
        r.write(command, RESET);
        wait(1, || false); // some by Intel stop the whole machine if asked at once
        if !wait(100, || r.read(command) & RESET == 0 && r.read(status) & NOT_READY == 0) {
            return None;
        }
        if r.read(operational + PAGESIZE) & 1 == 0 {
            return None; // not pages of 4 KiB
        }

        let reach = if params & 1 != 0 { u64::MAX } else { 1 << 32 };
        let memory = Dma::new(FRAMES, reach)?;
        // Frames it wants for itself.
        let spare = (params2 >> 21 & 0x1F) << 5 | params2 >> 27;
        if spare > 0 {
            let frames = Dma::new(spare as usize, reach)?;
            for i in 0..spare as usize {
                write64(&memory, SPARE_LIST + 8 * i, frames.phys(i * PAGE));
            }
            write64(&memory, SLOTS, memory.phys(SPARE_LIST));
        }
        write64(&memory, EVENT_TABLE, memory.phys(EVENTS));
        memory.write(EVENT_TABLE + 8, ENTRIES as u32);
        let commands = Ring::new(&memory, COMMANDS);

        // It has forgotten all of the firmware's, and reads the table of the events as soon as
        // it is told where it is.
        device.allow_dma();
        r.write(operational + CONFIG, slots);
        r.write64(operational + DCBAAP, memory.phys(SLOTS));
        r.write64(operational + CRCR, commands.position(&memory));
        r.write(runtime + ERSTSZ, 1);
        r.write64(runtime + ERDP, memory.phys(EVENTS));
        r.write64(runtime + ERSTBA, memory.phys(EVENT_TABLE));
        r.write(command, RUN);
        let mut c = Controller {
            registers: r,
            memory,
            operational,
            runtime,
            doorbells,
            ports,
            slots,
            context: if params & 1 << 2 != 0 { 64 } else { 32 },
            reach,
            commands,
            event: 0,
            event_cycle: true,
            devices: Vec::new(),
            reports: VecDeque::new(),
            stuck: Vec::new(),
            last_id: 0,
            deadline: u64::MAX,
            dead: false,
        };
        if !wait(10, || c.registers.read(status) & HALTED == 0) {
            device.quiet();
            return None;
        }
        for port in 0..ports {
            c.write_port(port, POWER);
        }
        c.attend();
        Some(c)
    }

    fn port(&self, port: u32) -> u64 {
        self.operational + PORTS + 16 * port as u64
    }

    fn write_port(&self, port: u32, bits: u32) {
        let at = self.port(port);
        self.registers.write(at, self.registers.read(at) & KEEP | bits);
    }

    pub fn ports(&self) -> u32 {
        self.ports
    }

    pub fn is_connected(&self, port: u32) -> bool {
        self.registers.read(self.port(port)) & CONNECTED != 0
    }

    /// Was it taken away since the last time, even if there is something again?
    pub fn has_changed(&self, port: u32) -> bool {
        let changed = self.registers.read(self.port(port)) & 1 << 17 != 0;
        if changed {
            self.write_port(port, 1 << 17);
        }
        changed
    }

    fn next_event(&mut self) -> Option<Event> {
        let at = EVENTS + self.event * 16;
        let control = self.memory.read(at + 12);
        if (control & 1 != 0) != self.event_cycle {
            return None;
        }
        arch::device_barrier(); // the rest of it, now that it is ours
        let entry = self.memory.read(at) as u64 | (self.memory.read(at + 4) as u64) << 32;
        let status = self.memory.read(at + 8);
        self.event = (self.event + 1) % ENTRIES;
        if self.event == 0 {
            self.event_cycle = !self.event_cycle;
        }
        // 1 << 3: seen up to here.
        let seen = self.memory.phys(EVENTS + self.event * 16) | 1 << 3;
        self.registers.write64(self.runtime + ERDP, seen);
        Some(Event {
            kind: control >> 10 & 0x3F,
            entry,
            code: status >> 24,
            missing: status & 0xFF_FFFF,
            slot: (control >> 24) as u8,
            endpoint: (control >> 16 & 0x1F) as usize,
        })
    }

    /// Reads what has happened, and keeps what the keyboards say.
    pub fn attend(&mut self) {
        // No more than a lap: it could be faster than us, or pretend to be.
        for _ in 0..ENTRIES {
            let Some(event) = self.next_event() else { break };
            self.sort(event);
        }
        for id in core::mem::take(&mut self.stuck) {
            let Ok(d) = self.device(id) else { continue };
            d.errors += 1;
            let Some(end) = d.others.first().map(|o| o.0).filter(|_| d.errors <= 5) else { continue };
            self.unblock(id, end.index());
            if self.tell(id, [0x02, 1, 0, 0], end.address as u16).is_ok() {
                self.listen(id);
            } else {
                self.stuck.push(id);
            }
        }
    }

    /// Something nobody is waiting for: of use only if a keyboard says it.
    fn sort(&mut self, e: Event) {
        let Some(d) = self.devices.iter_mut().find(|d| d.slot == e.slot && !d.dead) else { return };
        let Some((end, _)) = d.others.first().filter(|o| o.0.interrupt && o.0.index() == e.endpoint)
        else {
            return;
        };
        if e.kind != TRANSFER_EVENT || STOPPED.contains(&e.code) {
            return;
        }
        let id = d.id;
        let mut report = [0; REPORT_LEN];
        let fine = matches!(e.code, DONE | SHORT);
        if fine {
            d.errors = 0;
            if e.missing as usize + REPORT_LEN <= end.packet as usize {
                d.memory.copy(REPORT, &mut report);
            }
            self.listen(id);
        } else {
            self.stuck.push(id); // and no key stays down meanwhile
        }
        if self.reports.len() < ENTRIES {
            self.reports.push_back((id, report));
        }
    }

    /// What a keyboard has said, and which.
    pub fn report(&mut self) -> Option<(u64, [u8; REPORT_LEN])> {
        self.reports.pop_front()
    }

    fn patience(&self, ticks: u64) -> u64 {
        ticks.min(self.deadline.saturating_sub(arch::timer_ticks()))
    }

    /// Waits for something in particular. The rest is not lost meanwhile.
    fn expect(&mut self, ticks: u64, wanted: impl Fn(&Event) -> bool) -> Option<Event> {
        let end = arch::timer_ticks() + ticks + 1;
        loop {
            while let Some(event) = self.next_event() {
                if wanted(&event) {
                    return Some(event);
                }
                self.sort(event);
                if arch::timer_ticks() > end {
                    return None;
                }
            }
            if arch::timer_ticks() > end {
                return None;
            }
            core::hint::spin_loop();
        }
    }

    /// Asks the controller for something. Gives the slot it is about.
    fn command(&mut self, parameter: u64, control: u32) -> Result<u8, Error> {
        if self.dead {
            return Err(Error::Silent);
        }
        // The deadline is for what depends on a device: tidying up takes what it takes.
        let ticks = if control >> 10 & 0x3F == ADDRESS_DEVICE { self.patience(500) } else { 500 };
        let entry = self.commands.push(&self.memory, parameter, 0, control);
        self.registers.write(self.doorbells, 0);
        match self.expect(ticks, |e| {
            e.kind == COMMAND_EVENT && e.entry == entry && e.code != RING_STOPPED
        }) {
            Some(e) if e.code == DONE => Ok(e.slot),
            Some(_) => Err(Error::Failed),
            None => {
                // A device may keep it waiting for ever: it is only that one to give up.
                let control = self.operational + CRCR;
                self.registers.write64(control, 1 << 2);
                let r = &self.registers;
                self.dead = !wait(500, || r.read(control) & 1 << 3 == 0);
                self.registers.write64(control, self.commands.position(&self.memory));
                Err(Error::Silent)
            }
        }
    }

    fn device(&mut self, id: u64) -> Result<&mut Device, Error> {
        self.devices.iter_mut().find(|d| d.id == id && !d.dead).ok_or(Error::Silent)
    }

    /// Wakes up what has been plugged in, and gives it an address. `again`: it may already
    /// have one, and has to forget it.
    pub fn connect(&mut self, port: u32, again: bool) -> Result<u64, Error> {
        let at = self.port(port);
        // Contacts bounce, and nobody can talk before this.
        wait(10, || false);
        self.write_port(port, CHANGES);
        if again || self.registers.read(at) & ENABLED == 0 {
            self.write_port(port, PORT_RESET);
            let r = &self.registers;
            if !wait(50, || r.read(at) & (ENABLED | WAS_RESET) == ENABLED | WAS_RESET) {
                return Err(Error::Silent);
            }
            wait(1, || false);
        }
        self.write_port(port, CHANGES);
        let speed = self.registers.read(at) >> 10 & 0xF;
        let packet = match speed {
            1 | 2 => 8, // full, and low
            3 => 64,
            _ => 512,
        };

        let slot = self.command(0, ENABLE_SLOT << 10)?;
        // If it gives away the slot of one it had not let go of, now it has.
        let old = self.devices.iter().position(|d| d.slot == slot && d.dead);
        let old = old.map(|i| self.devices.remove(i).memory);
        if slot == 0 || slot as u32 > self.slots || self.devices.iter().any(|d| d.slot == slot) {
            self.dead = true; // it is making things up
            return Err(Error::Failed);
        }
        let Some(memory) = Dma::new(DEVICE_FRAMES, self.reach) else {
            if self.command(0, DISABLE_SLOT << 10 | (slot as u32) << 24).is_ok() {
                old.into_iter().for_each(Dma::free);
            }
            return Err(Error::Failed);
        };
        let control = Ring::new(&memory, RINGS);
        write64(&self.memory, SLOTS + 8 * slot as usize, memory.phys(CONTEXT));
        old.into_iter().for_each(Dma::free); // not before: the table still named it
        let dequeue = control.position(&memory);
        self.last_id += 1;
        let id = self.last_id;
        self.devices.push(Device {
            id, slot, port, speed, memory, control, others: Vec::new(), errors: 0, dead: false,
        });
        self.describe(id, 0, 1, &[(1, [0, 3 << 1 | 4 << 3 | packet << 16, dequeue as u32, (dequeue >> 32) as u32, 8])]);
        let done = self.command_about(id, ADDRESS_DEVICE);
        if let Err(why) = done {
            self.disconnect(id);
            return Err(why);
        }
        wait(1, || false); // it has the time to learn its address
        Ok(id)
    }

    /// Writes down what the next command is about: the device, and these endpoints.
    /// `again`: those that have to be closed before.
    fn describe(&mut self, id: u64, again: u32, last: usize, endpoints: &[(usize, [u32; 5])]) {
        let size = self.context;
        let Ok(d) = self.device(id) else { return };
        let flags = endpoints.iter().fold(1, |f, e| f | 1 << e.0);
        d.memory.fill(INPUT, &[0; 33 * 64]);
        d.memory.write(INPUT, again);
        d.memory.write(INPUT + 4, flags);
        d.memory.write(INPUT + size, (last as u32) << 27 | d.speed << 20);
        d.memory.write(INPUT + size + 4, (d.port + 1) << 16);
        for (index, words) in endpoints {
            let at = INPUT + (index + 1) * size;
            words.iter().enumerate().for_each(|(i, &w)| d.memory.write(at + 4 * i, w));
        }
    }

    fn command_about(&mut self, id: u64, kind: u32) -> Result<(), Error> {
        let d = self.device(id)?;
        let (slot, input) = (d.slot, d.memory.phys(INPUT));
        self.command(input, kind << 10 | (slot as u32) << 24).map(|_| ())
    }

    /// The size of the packets of the control endpoint, now that the device has said it.
    pub fn set_packet(&mut self, id: u64, packet: u8) -> Result<(), Error> {
        self.describe(id, 0, 1, &[(1, [0, 3 << 1 | 4 << 3 | (packet as u32) << 16, 0, 0, 8])]);
        self.command_about(id, EVALUATE_CONTEXT)
    }

    /// Opens at most two more endpoints.
    pub fn open(&mut self, id: u64, endpoints: &[Endpoint]) -> Result<(), Error> {
        assert!(endpoints.len() <= 2);
        let d = self.device(id)?;
        for (i, &e) in endpoints.iter().enumerate() {
            let ring = Ring::new(&d.memory, RINGS + (i + 1) * PAGE);
            d.others.push((e, ring));
        }
        self.configure(id, false)
    }

    /// Opens them again: both sides start to count from zero.
    pub fn reopen(&mut self, id: u64) -> Result<(), Error> {
        let d = self.device(id)?;
        let slot = d.slot;
        let all: Vec<_> = d.others.iter().map(|o| o.0.index()).collect();
        for index in all {
            // Refused if it is not running, and that is as good.
            let _ = self.command(0, STOP_ENDPOINT << 10 | (slot as u32) << 24 | (index as u32) << 16);
        }
        self.configure(id, true)
    }

    fn configure(&mut self, id: u64, again: bool) -> Result<(), Error> {
        let d = self.device(id)?;
        let words = |(e, ring): &(Endpoint, Ring)| (e.index(), e.words(d.speed, ring.position(&d.memory)));
        let words: Vec<_> = d.others.iter().map(words).collect();
        let flags = if again { words.iter().fold(0, |f, w| f | 1 << w.0) } else { 0 };
        let last = words.iter().map(|w| w.0).max().unwrap_or(1);
        self.describe(id, flags, last, &words);
        self.command_about(id, CONFIGURE_ENDPOINT)
    }

    /// It is not there any more. Its memory comes back, if the controller agrees.
    pub fn disconnect(&mut self, id: u64) {
        let Some(i) = self.devices.iter().position(|d| d.id == id) else { return };
        let slot = self.devices[i].slot;
        let done = self.command(0, DISABLE_SLOT << 10 | (slot as u32) << 24);
        self.reports.retain(|r| r.0 != id);
        if done.is_ok() {
            write64(&self.memory, SLOTS + 8 * slot as usize, 0);
            self.devices.remove(i).memory.free();
        } else {
            self.devices[i].dead = true;
        }
    }

    /// Hands over the entries for an endpoint, and waits for the last. Gives how many bytes
    /// are missing.
    fn transfer(&mut self, id: u64, index: usize, entries: &[(u64, u32, u32)]) -> Result<u32, Error> {
        let Device { slot, memory, control, others, .. } = self.device(id)?;
        let slot = *slot;
        let ring = match index {
            1 => control,
            _ => &mut others.iter_mut().find(|o| o.0.index() == index).ok_or(Error::Failed)?.1,
        };
        let push = |&(parameter, status, control)| ring.push(memory, parameter, status, control);
        let ours: Vec<u64> = entries.iter().map(push).collect();
        self.ring(slot, index);
        match self.expect(self.patience(1000), |e| e.kind == TRANSFER_EVENT && e.slot == slot && ours.contains(&e.entry)) {
            Some(e) if matches!(e.code, DONE | SHORT) => Ok(e.missing),
            Some(_) => {
                self.unblock(id, index);
                Err(Error::Failed)
            }
            None => {
                self.device(id)?.dead = true;
                Err(Error::Silent)
            }
        }
    }

    fn ring(&self, slot: u8, index: usize) {
        self.registers.write(self.doorbells + 4 * slot as u64, index as u32);
    }

    /// After an error an endpoint stops, until it is told where to go on from.
    fn unblock(&mut self, id: u64, index: usize) {
        let Ok(d) = self.device(id) else { return };
        let about = (d.slot as u32) << 24 | (index as u32) << 16;
        // The first is for one that has stopped by itself, the second for the others: one of
        // the two is refused.
        let _ = self.command(0, RESET_ENDPOINT << 10 | about);
        let _ = self.command(0, STOP_ENDPOINT << 10 | about);
        let Ok(d) = self.device(id) else { return };
        let other = d.others.iter().find(|o| o.0.index() == index).map(|o| &o.1);
        let position = other.unwrap_or(&d.control).position(&d.memory);
        if self.command(position, SET_DEQUEUE << 10 | about).is_err()
            && let Ok(d) = self.device(id)
        {
            d.dead = true;
        }
    }

    /// A question to the device: what it answers goes in `into`.
    pub fn ask(&mut self, id: u64, request: [u8; 4], index: u16, into: &mut [u8]) -> Result<(), Error> {
        assert!(into.len() <= PAGE);
        let len = into.len() as u16;
        let [i, l] = [index, len].map(u16::to_le_bytes);
        let [a, b, c, d] = request;
        let setup = u64::from_le_bytes([a, b, c, d, i[0], i[1], l[0], l[1]]);
        let memory = &self.device(id)?.memory;
        memory.fill(BUFFER, &[0; PAGE][..into.len()]); // a short answer ends with zeroes
        let buffer = memory.phys(BUFFER);
        let inwards = a & 0x80 != 0;
        if len == 0 {
            self.transfer(id, 1, &[
                (setup, 8, SETUP << 10 | INLINE),
                (0, 0, STATUS << 10 | INWARDS | TELL),
            ])?;
            return Ok(());
        }
        assert!(inwards);
        self.transfer(id, 1, &[
            (setup, 8, SETUP << 10 | INLINE | 3 << 16),
            (buffer, len as u32, DATA << 10 | INWARDS),
            (0, 0, STATUS << 10 | TELL),
        ])?;
        self.device(id)?.memory.copy(BUFFER, into);
        Ok(())
    }

    pub fn tell(&mut self, id: u64, request: [u8; 4], index: u16) -> Result<(), Error> {
        self.ask(id, request, index, &mut [])
    }

    pub fn send(&mut self, id: u64, to: &Endpoint, bytes: &[u8]) -> Result<(), Error> {
        let memory = &self.device(id)?.memory;
        memory.fill(BUFFER, bytes);
        let entry = (memory.phys(BUFFER), bytes.len() as u32, NORMAL << 10 | TELL);
        match self.transfer(id, to.index(), &[entry])? {
            0 => Ok(()),
            _ => Err(Error::Failed),
        }
    }

    /// Gives how many bytes have arrived.
    pub fn receive(&mut self, id: u64, from: &Endpoint, into: &mut [u8]) -> Result<usize, Error> {
        let len = into.len();
        assert!(len <= PAGE);
        let entry = (self.device(id)?.memory.phys(BUFFER), len as u32, NORMAL << 10 | TELL | TELL_SHORT);
        let missing = self.transfer(id, from.index(), &[entry])? as usize;
        let arrived = len.checked_sub(missing).ok_or(Error::Failed)?;
        self.device(id)?.memory.copy(BUFFER, &mut into[..arrived]);
        Ok(arrived)
    }

    /// Lets a keyboard say one more thing, on its only other endpoint.
    pub fn listen(&mut self, id: u64) {
        let Ok(Device { slot, memory, others, .. }) = self.device(id) else { return };
        let Some((end, ring)) = others.first_mut() else { return };
        let (slot, index) = (*slot, end.index());
        let buffer = memory.phys(REPORT);
        // As much as it could send: more than it is given room for is an error.
        ring.push(memory, buffer, end.packet as u32, NORMAL << 10 | TELL | TELL_SHORT);
        self.ring(slot, index);
    }
}

fn write64(memory: &Dma, at: usize, value: u64) {
    memory.write(at, value as u32);
    memory.write(at + 4, (value >> 32) as u32);
}

/// How often to listen, as a power of two of 125 microseconds. Slow devices say it in
/// milliseconds, the others already as a power.
pub fn interval(speed: u32, said: u8) -> u32 {
    match speed {
        1 | 2 => said.max(1).ilog2() + 3,
        _ => (said.max(1) - 1).min(15) as u32,
    }
}
