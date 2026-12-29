// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// usb.rs — what is plugged in: keyboards, and sticks and disks to read.
//
// A device describes itself in a list of descriptors. Whoever made it is not trusted: a
// stick can say that it is anything, and be anything. What this kernel gives to a
// keyboard is what a keyboard can do, and nothing here writes on a disk.
// ponytail: no hubs. What is behind one is not seen, until we speak to them.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use crate::console::kerr;
use crate::disk::{self, Disk, Driver, Error, Identity};
use crate::ktest::kcheck;
use crate::lock::{Lock, Turns};
use crate::xhci::{Controller, Endpoint, REPORT_LEN, interval};
use crate::{TIMER_HZ, arch, keyboard, pci, task, volume};

struct Bus(Turns<State>);

struct State {
    controller: Controller,
    /// By port. None: nothing there, or nothing of use.
    attached: Vec<Option<Attached>>,
    /// Was there something, of use or not?
    connected: Vec<bool>,
}

struct Attached {
    id: u64,
    kind: Kind,
}

enum Kind {
    Keyboard(Keys),
    Disk(Arc<Disk>),
}

static BUSES: Lock<Vec<Arc<Bus>>> = Lock::new(Vec::new());

/// What a device is good for, out of its descriptors.
#[derive(Debug, PartialEq)]
struct Function {
    configuration: u8,
    interface: u8,
    is_keyboard: bool,
    /// The keyboard's; or the one inwards, and the one outwards.
    endpoints: Vec<Endpoint>,
}

/// The first thing in the list that we know how to use.
fn function(list: &[u8]) -> Option<Function> {
    let configuration = *list.get(5)?;
    let mut rest = list;
    let mut found: Option<Function> = None;
    while let [len, kind, ..] = *rest {
        let (this, next) = rest.split_at_checked(len as usize).filter(|_| len >= 2)?;
        rest = next;
        match (kind, this) {
            // An interface, in its main form: number, form, endpoints, and what it is.
            (4, &[_, _, interface, form, _, class, subclass, protocol, ..]) => {
                if found.as_ref().is_some_and(Function::is_whole) {
                    break;
                }
                // A keyboard as simple as a firmware needs, or a disk that speaks SCSI.
                let known = form == 0 && matches!((class, subclass, protocol), (3, 1, 1) | (8, 6, 0x50));
                found = known.then(|| Function {
                    configuration, interface, is_keyboard: class == 3, endpoints: Vec::new(),
                });
            }
            (5, &[_, _, address, kind, low, high, interval, ..]) => {
                let Some(f) = &mut found else { continue };
                let interrupt = kind & 3 == 3;
                let packet = u16::from_le_bytes([low, high]) & 0x7FF;
                let inwards = address & 0x80 != 0;
                let same = f.endpoints.iter().any(|e| e.address & 0x80 == address & 0x80);
                let wanted = if f.is_keyboard { interrupt && inwards } else { kind & 3 == 2 };
                if wanted && !same && address & 0xF != 0 && (8..=1024).contains(&packet) {
                    f.endpoints.push(Endpoint { address: address & 0x8F, interrupt, packet, interval });
                }
            }
            _ => {}
        }
    }
    let mut f = found.filter(Function::is_whole)?;
    f.endpoints.sort_by_key(|e| !e.address); // inwards first
    Some(f)
}

impl Function {
    fn is_whole(&self) -> bool {
        self.endpoints.len() == if self.is_keyboard { 1 } else { 2 }
    }
}

/// How PS/2 calls each key, from the one USB calls 4 on. 0: it writes nothing. With
/// 0x80: one of those with 0xE0 in front.
const CODES: [u8; 97] = [
    0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, // a to m
    0x31, 0x18, 0x19, 0x10, 0x13, 0x1F, 0x14, 0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C, // n to z
    0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, // 1 to 0
    0x1C, 0x01, 0x0E, 0x0F, 0x39, // Enter, Esc, Backspace, Tab, space
    0x0C, 0x0D, 0x1A, 0x1B, 0x2B, 0x2B, 0x27, 0x28, 0x29, 0x33, 0x34, 0x35, 0x3A, // to Caps Lock
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // F1 to Pause
    0xD2, 0xC7, 0xC9, 0xD3, 0xCF, 0xD1, 0xCD, 0xCB, 0xD0, 0xC8, // Ins to the arrows
    0, 0xB5, 0x37, 0x4A, 0x4E, 0x9C, // the keypad: / * - + Enter
    0x4F, 0x50, 0x51, 0x4B, 0x4C, 0x4D, 0x47, 0x48, 0x49, 0x52, 0x53, // 1 to 0, and the dot
    0x56, // near the left Shift
];

/// Control, Shift, Alt on the left and then on the right, a bit each.
const MODIFIERS: [u8; 8] = [0x1D, 0x2A, 0x38, 0, 0x9D, 0x36, 0xB8, 0];

/// The keys that are down. A USB keyboard says which they are, and not what has changed;
/// nor does it repeat the one that stays down.
struct Keys {
    last: [u8; REPORT_LEN],
    /// The last one pressed, and when to press it again.
    held: Option<(u8, u64)>,
}

impl Keys {
    const fn new() -> Self {
        Keys { last: [0; REPORT_LEN], held: None }
    }

    fn say(code: u8, pressed: bool, feed: &mut dyn FnMut(&[u8])) {
        if code == 0 {
            return;
        }
        let key = code & 0x7F | if pressed { 0 } else { 0x80 };
        if code & 0x80 != 0 { feed(&[0xE0, key]) } else { feed(&[key]) }
    }

    fn code(key: u8) -> u8 {
        key.checked_sub(4).and_then(|k| CODES.get(k as usize)).copied().unwrap_or(0)
    }

    /// The modifiers in the first byte, then up to six keys from the third on.
    fn report(&mut self, new: [u8; REPORT_LEN], now: u64, feed: &mut dyn FnMut(&[u8])) {
        if new[2..].contains(&1) {
            return; // too many at once: it cannot tell which
        }
        let old = core::mem::replace(&mut self.last, new);
        for (bit, &code) in MODIFIERS.iter().enumerate() {
            if (old[0] ^ new[0]) & 1 << bit != 0 {
                Self::say(code, new[0] & 1 << bit != 0, feed);
            }
        }
        for &key in old[2..].iter().filter(|k| !new[2..].contains(k)) {
            Self::say(Self::code(key), false, feed);
            self.held = self.held.filter(|h| h.0 != key);
        }
        for &key in new[2..].iter().filter(|k| !old[2..].contains(k)) {
            Self::say(Self::code(key), true, feed);
            self.held = Some((key, now + TIMER_HZ as u64 / 2));
        }
    }

    fn repeat(&mut self, now: u64, feed: &mut dyn FnMut(&[u8])) {
        if let Some((key, at)) = self.held
            && now >= at
        {
            self.held = Some((key, now + TIMER_HZ as u64 / 25));
            // Not Caps Lock: it would go on and off.
            if Self::code(key) != 0x3A {
                Self::say(Self::code(key), true, feed);
            }
        }
    }
}

/// A disk that speaks SCSI, in the envelopes of USB.
struct Stick {
    bus: Arc<Bus>,
    link: Link,
    sector: usize,
}

#[derive(Clone)]
struct Link {
    id: u64,
    interface: u8,
    inwards: Endpoint,
    outwards: Endpoint,
    tag: u32,
    /// It lost count of what was asked: what it says next would be about something else.
    lost: bool,
    /// It says that something is missing when nothing is. Some do, all the time.
    miscounts: bool,
}

/// The envelope of a command, for an answer of `len` bytes.
fn envelope(tag: u32, len: u32, command: &[u8]) -> [u8; 31] {
    let mut b = [0; 31];
    b[..4].copy_from_slice(b"USBC");
    b[4..8].copy_from_slice(&tag.to_le_bytes());
    b[8..12].copy_from_slice(&len.to_le_bytes());
    b[12] = 0x80; // inwards
    b[14] = command.len() as u8;
    b[15..15 + command.len()].copy_from_slice(command);
    b
}

fn read_command(sector: u64, count: u16) -> Vec<u8> {
    let count = count.to_be_bytes();
    match u32::try_from(sector) {
        Ok(sector) => {
            let s = sector.to_be_bytes();
            vec![0x28, 0, s[0], s[1], s[2], s[3], 0, count[0], count[1], 0]
        }
        Err(_) => {
            let mut c = vec![0x88, 0];
            c.extend_from_slice(&sector.to_be_bytes());
            c.extend_from_slice(&[0, 0, count[0], count[1], 0, 0]);
            c
        }
    }
}

impl Link {
    /// Sends a command, and gives how many bytes of the answer have arrived.
    fn run(&mut self, c: &mut Controller, command: &[u8], into: &mut [u8]) -> Result<usize, Error> {
        if self.lost {
            // From the start: the whole of it, then its two endpoints.
            c.tell(self.id, [0x21, 0xFF, 0, 0], self.interface as u16)?;
            self.clear(c, self.inwards)?;
            self.clear(c, self.outwards)?;
            c.reopen(self.id)?;
        }
        self.tag = self.tag.wrapping_add(1);
        self.lost = true; // until the end proves otherwise
        c.send(self.id, &self.outwards, &envelope(self.tag, into.len() as u32, command))?;
        let mut arrived = 0;
        if !into.is_empty() {
            match c.receive(self.id, &self.inwards, into) {
                Ok(n) => arrived = n,
                // It has nothing to say about this: the verdict comes all the same.
                Err(Error::Failed) => self.clear(c, self.inwards)?,
                Err(why) => return Err(why),
            }
        }
        let mut verdict = [0; 13];
        let len = match c.receive(self.id, &self.inwards, &mut verdict) {
            Err(Error::Failed) => {
                self.clear(c, self.inwards)?;
                c.receive(self.id, &self.inwards, &mut verdict)?
            }
            other => other?,
        };
        if len != 13 || verdict[..4] != *b"USBS" || verdict[4..8] != self.tag.to_le_bytes() || verdict[12] > 1 {
            return Err(Error::Failed);
        }
        self.lost = false;
        // How much of it is not the answer, whatever has arrived.
        let extra = u32::from_le_bytes([verdict[8], verdict[9], verdict[10], verdict[11]]) as usize;
        // These two answers have one length only.
        if extra != 0 && verdict[12] == 0 && matches!(command[0], 0x12 | 0x25) && arrived == into.len() {
            self.miscounts = true;
        }
        if !self.miscounts {
            arrived = arrived.min(into.len().saturating_sub(extra));
        }
        if verdict[12] == 0 { Ok(arrived) } else { Err(Error::Failed) }
    }

    /// The device too has to know that its endpoint goes on.
    fn clear(&self, c: &mut Controller, end: Endpoint) -> Result<(), Error> {
        c.tell(self.id, [0x02, 1, 0, 0], end.address as u16)
    }

    fn identify(&mut self, c: &mut Controller) -> Result<Identity, Error> {
        let mut about = [0; 36];
        self.run(c, &[0x12, 0, 0, 0, 36, 0], &mut about)?;
        if about[0] != 0 {
            return Err(Error::Failed); // a CD, or a reader with nothing in it
        }
        // It may take a while, if something has to spin, and each refusal wants to be asked why.
        while let Err(why) = self.run(c, &[0; 6], &mut []) {
            let mut sense = [0; 18];
            self.run(c, &[0x03, 0, 0, 0, 18, 0], &mut sense)?;
            let empty = sense[12] == 0x3A;
            if why != Error::Failed || empty || arch::timer_ticks() >= c.deadline {
                return Err(why);
            }
            task::sleep(10);
        }
        let mut b = [0; 32];
        let whole = |n, wanted| if n == wanted { Ok(()) } else { Err(Error::Failed) };
        whole(self.run(c, &[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], &mut b[..8])?, 8)?;
        let word = |b: &[u8], at: usize| u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
        let (mut last, mut sector) = (word(&b, 0) as u64, word(&b, 4));
        if last == u32::MAX as u64 {
            let mut command = [0; 16];
            (command[0], command[1], command[13]) = (0x9E, 0x10, 32);
            whole(self.run(c, &command, &mut b)?, 32)?;
            last = (word(&b, 0) as u64) << 32 | word(&b, 4) as u64;
            sector = word(&b, 8);
        }
        let sectors = last.checked_add(1).ok_or(Error::Failed)?;
        Identity::new(&about[8..32], sectors, sector as usize).ok_or(Error::Failed)
    }
}

impl Driver for Stick {
    fn read(&mut self, sector: u64, into: &mut [u8]) -> Result<(), Error> {
        let command = read_command(sector, (into.len() / self.sector) as u16);
        let link = &mut self.link;
        let arrived = self.bus.0.with(|s| {
            let arrived = link.run(&mut s.controller, &command, into);
            s.keys(); // who reads a lot must not make who types wait
            arrived
        })?;
        if arrived == into.len() { Ok(()) } else { Err(Error::Failed) }
    }
}

/// Finds out what is in a port, and gets it ready.
fn attach(bus: &Arc<Bus>, c: &mut Controller, port: u32, again: bool) -> Result<Option<Attached>, Error> {
    // For all of it, or one that answers a little at a time would keep the others waiting.
    c.deadline = arch::timer_ticks() + 10 * TIMER_HZ as u64;
    let found = c.connect(port, again).and_then(|id| Ok((id, set_up(bus, c, id))));
    c.deadline = u64::MAX;
    let (id, kind) = found?;
    if !matches!(kind, Ok(Some(_))) {
        c.disconnect(id);
    }
    Ok(kind?.map(|kind| Attached { id, kind }))
}

fn set_up(bus: &Arc<Bus>, c: &mut Controller, id: u64) -> Result<Option<Kind>, Error> {
    // The start of what it says of itself has the size of its packets.
    let mut start = [0; 8];
    c.ask(id, [0x80, 6, 0, 1], 0, &mut start)?;
    if matches!(start[7], 16 | 32 | 64) {
        c.set_packet(id, start[7])?;
    }
    let mut head = [0; 9];
    c.ask(id, [0x80, 6, 0, 2], 0, &mut head)?;
    let len = u16::from_le_bytes([head[2], head[3]]) as usize;
    let mut list = vec![0; len.clamp(9, 4096)];
    c.ask(id, [0x80, 6, 0, 2], 0, &mut list)?;
    let Some(f) = function(&list) else { return Ok(None) };

    c.open(id, &f.endpoints)?;
    c.tell(id, [0x00, 9, f.configuration, 0], 0)?;
    if f.is_keyboard {
        c.tell(id, [0x21, 0x0B, 0, 0], f.interface as u16)?; // speak simply
        c.listen(id);
        keyboard::announce();
        return Ok(Some(Kind::Keyboard(Keys::new())));
    }
    let [inwards, outwards] = f.endpoints[..] else { return Ok(None) };
    let mut link = Link { id, interface: f.interface, inwards, outwards, tag: 0, lost: false, miscounts: false };
    let identity = link.identify(c)?;
    let stick = Stick { bus: bus.clone(), link, sector: identity.sector };
    Ok(Some(Kind::Disk(Arc::new(Disk::new("USB", identity, Box::new(stick))))))
}

impl State {
    /// Passes on what the keyboards have said.
    fn keys(&mut self) {
        let now = arch::timer_ticks();
        while let Some((id, report)) = self.controller.report() {
            for a in self.attached.iter_mut().flatten().filter(|a| a.id == id) {
                if let Kind::Keyboard(keys) = &mut a.kind {
                    keys.report(report, now, &mut keyboard::feed_whole);
                }
            }
        }
        for a in self.attached.iter_mut().flatten() {
            if let Kind::Keyboard(keys) = &mut a.kind {
                keys.repeat(now, &mut keyboard::feed_whole);
            }
        }
    }
}

impl Bus {
    /// Listens to the keyboards, and looks at the ports. Gives the disks that have come
    /// and those that are gone.
    fn attend(self: &Arc<Self>) -> (Vec<Arc<Disk>>, Vec<Arc<Disk>>) {
        let (mut new, mut gone) = (Vec::new(), Vec::new());
        self.0.with(|s| {
            let c = &mut s.controller;
            c.attend();
            for port in 0..c.ports() {
                let i = port as usize;
                let changed = c.has_changed(port);
                let connected = c.is_connected(port);
                if s.connected[i] && (changed || !connected) {
                    s.connected[i] = false;
                    if let Some(old) = s.attached[i].take() {
                        c.disconnect(old.id);
                        match old.kind {
                            Kind::Disk(disk) => gone.push(disk),
                            // Nothing stays pressed.
                            Kind::Keyboard(mut keys) => {
                                keys.report([0; REPORT_LEN], 0, &mut keyboard::feed_whole);
                            }
                        }
                    }
                }
                if connected && !s.connected[i] {
                    s.connected[i] = true;
                    // The first words of some are lost.
                    let mut found = attach(self, c, port, false);
                    if found.is_err() && c.is_connected(port) {
                        found = attach(self, c, port, true);
                    }
                    match found {
                        Ok(found) => s.attached[i] = found,
                        Err(why) => kerr!("usb: port {}: {why:?}\n", port + 1),
                    }
                    if let Some(Attached { kind: Kind::Disk(disk), .. }) = &s.attached[i] {
                        new.push(disk.clone());
                    }
                }
            }
            s.keys();
        });
        (new, gone)
    }
}

/// Starts a controller, and gives the disks that are already there.
pub fn start(device: &pci::Device) -> Vec<Arc<Disk>> {
    let Some(controller) = Controller::start(device) else {
        device.quiet();
        kerr!("usb: the controller does not start\n");
        return Vec::new();
    };
    // What is plugged in takes a while to be noticed.
    task::sleep(TIMER_HZ as u64 / 5);
    let ports = controller.ports() as usize;
    let attached = (0..ports).map(|_| None).collect();
    let bus = Arc::new(Bus(Turns::new(State { controller, attached, connected: vec![false; ports] })));
    BUSES.with(|b| b.push(bus.clone()));
    bus.attend().0
}

/// Looks after what is plugged in, from now on.
pub fn watch() {
    let buses = BUSES.with(|b| b.clone());
    if buses.is_empty() {
        return;
    }
    let started = task::spawn("usb", move || loop {
        for bus in &buses {
            let (new, gone) = bus.attend();
            for disk in &gone {
                volume::detach(disk);
                disk::remove(disk);
            }
            for disk in new {
                disk::add(disk.clone());
                volume::attach(&disk);
            }
        }
        task::sleep(1);
    });
    if let Err(why) = started {
        kerr!("usb: {why}\n");
    }
}

pub fn test() {
    // A keyboard with something more, that we do not know, before and after.
    let list = [
        &[9u8, 2, 0, 0, 3, 7, 0, 0, 50][..],
        &[9, 4, 0, 0, 1, 3, 0, 0, 0, 7, 5, 0x82, 3, 8, 0, 4], // no keyboard for a firmware
        &[9, 4, 1, 0, 1, 3, 1, 1, 0, 9, 0x21, 0, 0, 0, 0, 0, 0, 0, 7, 5, 0x81, 3, 8, 0, 10],
        &[9, 4, 2, 0, 1, 3, 1, 2, 0, 7, 5, 0x83, 3, 8, 0, 10],
    ].concat();
    let keys = Endpoint { address: 0x81, interrupt: true, packet: 8, interval: 10 };
    let wanted = Function { configuration: 7, interface: 1, is_keyboard: true, endpoints: vec![keys] };
    kcheck!(function(&list) == Some(wanted));
    let disk = [
        &[9u8, 2, 0, 0, 1, 1, 0, 0, 50, 9, 4, 0, 0, 2, 8, 6, 0x50, 0][..],
        &[7, 5, 0x02, 2, 0, 2, 0, 7, 5, 0x81, 2, 0, 2, 0],
        &[9, 4, 0, 1, 2, 8, 6, 0x62, 0, 7, 5, 0x83, 2, 0, 2, 0],
    ].concat();
    let ends = function(&disk).map(|f| f.endpoints.iter().map(|e| (e.address, e.packet)).collect::<Vec<_>>());
    kcheck!(ends == Some(vec![(0x81, 512), (0x02, 512)]));
    // Cut anywhere before its endpoint there is no keyboard; with a length of zero, or any
    // byte changed, there may be one or not, but there is an end.
    kcheck!((0..50).all(|cut| function(&list[..cut]).is_none()));
    let changed = (0..list.len()).flat_map(|i| [0, 1, 255].map(|v| (i, v)));
    kcheck!(changed.filter(|&(i, v)| {
        let mut b = list.clone();
        b[i] = v;
        function(&b).is_none()
    }).count() > 0);

    let mut keys = Keys::new();
    let said = |keys: &mut Keys, now, report: Option<[u8; 8]>| {
        let mut all = Vec::new();
        match report {
            Some(r) => keys.report(r, now, &mut |b| all.extend_from_slice(b)),
            None => keys.repeat(now, &mut |b| all.extend_from_slice(b)),
        }
        all
    };
    kcheck!(said(&mut keys, 0, Some([2, 0, 4, 0, 0, 0, 0, 0])) == [0x2A, 0x1E]); // Shift, a
    kcheck!(said(&mut keys, 0, Some([2, 0, 4, 0x52, 0, 0, 0, 0])) == [0xE0, 0x48]); // and up
    kcheck!(said(&mut keys, 0, Some([2, 0, 1, 1, 1, 1, 1, 1])).is_empty()); // too many
    kcheck!(said(&mut keys, 49, None).is_empty() && said(&mut keys, 50, None) == [0xE0, 0x48]);
    kcheck!(said(&mut keys, 53, None).is_empty() && said(&mut keys, 54, None) == [0xE0, 0x48]);
    kcheck!(said(&mut keys, 55, Some([0x40, 0, 4, 0, 0, 0, 0, 0])) == [0xAA, 0xE0, 0x38, 0xE0, 0xC8]);
    kcheck!(said(&mut keys, 999, None).is_empty()); // the last one is no longer down
    kcheck!(said(&mut keys, 999, Some([0; 8])) == [0xE0, 0xB8, 0x9E]);
    // Whatever key it says: none is outside the table.
    kcheck!((0..=255).filter(|&k| Keys::code(k) != 0).count() == 81);
    kcheck!([(0x1D, 0x2C), (0x27, 0x0B), (0x2D, 0x0C), (0x38, 0x35), (0x39, 0x3A), (0x58, 0x9C), (0x64, 0x56)]
        .iter()
        .all(|&(key, code)| Keys::code(key) == code));

    let e = envelope(0x0403_0201, 512, &[0x28, 9]);
    kcheck!(e[..17] == *b"USBC\x01\x02\x03\x04\x00\x02\0\0\x80\0\x02\x28\x09" && e[17..] == [0; 14]);
    kcheck!(read_command(0x0102_0304, 8) == [0x28, 0, 1, 2, 3, 4, 0, 0, 8, 0]);
    kcheck!(read_command(0x1_0000_0002, 8) == [0x88, 0, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 8, 0, 0]);
    // Every 10 ms is 2^6 times 125 microseconds, and a bit.
    kcheck!(interval(1, 10) == 6 && interval(2, 0) == 3 && interval(3, 4) == 3 && interval(4, 255) == 15);
}
