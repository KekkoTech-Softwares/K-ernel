// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// paging.rs — the kernel's own page tables, which replace the ones of boot.s.
//
// Two mappings and nothing else: the kernel image, each section with the
// permissions it needs, and physical memory at DIRECT_MAP. No page is ever
// writable and executable at once, whichever address it is reached from, and
// none of this can be seen by user programs.
//
// x86-64 and ARMv8 agree on the shape: four levels of 512 entries, 4 KiB pages,
// 48-bit addresses. What the bits of an entry mean is in arch/*/paging.rs.

use core::ops::Range;
use core::sync::atomic::{AtomicU64, Ordering};

use super::{RegionMap, pmm};
use crate::arch::{self, entry};
use crate::lock::Lock;

/// Where the kernel image is linked. Same value as in the linker scripts.
pub const KERNEL_BASE: u64 = 0xFFFF_FFFF_8000_0000;
/// Where physical memory is mapped.
pub const DIRECT_MAP: u64 = 0xFFFF_8000_0000_0000;
/// How much of it: what boot.s mapped, until init().
static DIRECT_MAP_SIZE: AtomicU64 = AtomicU64::new(arch::BOOT_MAPPED);

const PAGE: u64 = 4096;
const HUGE_PAGE: u64 = 2 << 20;

type Table = [u64; 512];

/// What a mapping is for, hence what it allows.
#[derive(Clone, Copy, PartialEq)]
pub enum Access {
    Code,
    ReadOnly,
    Data,
    /// What arch::devices() names: no caching, no speculation.
    Device,
    /// The same, and each access by itself and in order.
    Registers,
    /// The same three, for programs.
    UserCode,
    UserReadOnly,
    UserData,
}

impl Access {
    fn is_user(self) -> bool {
        matches!(self, Access::UserCode | Access::UserReadOnly | Access::UserData)
    }
}

/// What an entry of a table turns out to be.
pub enum Entry {
    Absent,
    Table(u64),
    Page { phys: u64, write: bool, execute: bool, user: bool },
}

/// Why touching an address failed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fault {
    Missing,
    Denied,
}

unsafe extern "C" {
    // Not variables: the linker script gives these names an address.
    static kernel_start: u8;
    static kernel_end: u8;
    static text_start: u8;
    static rodata_start: u8;
    static data_start: u8;
}

/// Where .text, .rodata and .data start, as the linker placed them.
pub fn sections() -> (u64, u64, u64) {
    (
        (&raw const text_start) as u64,
        (&raw const rodata_start) as u64,
        (&raw const data_start) as u64,
    )
}

/// The physical address of something inside the kernel image.
pub fn image_phys(virt: u64) -> u64 {
    virt - KERNEL_BASE + arch::load_address()
}

/// The physical range of the kernel image, .bss and boot stack included.
pub fn kernel_image() -> Range<u64> {
    image_phys((&raw const kernel_start) as u64)..image_phys((&raw const kernel_end) as u64)
}

/// The address to use to reach `len` bytes of physical memory, or None beyond
/// the end of it. There are holes: only RAM and known devices are there.
pub fn phys_to_virt(phys: u64, len: u64) -> Option<*mut u8> {
    let mapped = DIRECT_MAP_SIZE.load(Ordering::Relaxed);
    (phys.checked_add(len)? <= mapped).then_some((DIRECT_MAP + phys) as *mut u8)
}

/// The other way round, for an address that phys_to_virt() gave.
pub fn virt_to_phys(at: *mut u8) -> u64 {
    at as u64 - DIRECT_MAP
}

fn table(phys: u64) -> *mut Table {
    phys_to_virt(phys, PAGE).expect("paging: table out of reach").cast()
}

/// A frame full of zeroes.
pub fn new_table() -> Option<u64> {
    let phys = pmm::alloc_contig(1, 1)?;
    clear_table(phys);
    Some(phys)
}

/// `phys` is a whole frame, just allocated.
fn clear_table(phys: u64) {
    arch::flush_cache(table(phys).cast(), PAGE);
    // SAFETY: per the caller: nobody else has it.
    unsafe { table(phys).write_volatile([0; 512]) }
}

/// The root of a new tree: one table or more, as the machine wants.
pub fn new_root() -> Option<u64> {
    let root = pmm::alloc_contig(entry::ROOTS, entry::ROOTS)?;
    for phys in (root..).step_by(PAGE as usize).take(entry::ROOTS) {
        clear_table(phys);
    }
    Some(root)
}

/// The bytes of a frame.
pub fn frame(phys: u64) -> *mut [u8; PAGE as usize] {
    table(phys).cast()
}

/// Maps one page, creating the tables on the way. Refuses to map something twice.
pub fn map(
    root: u64,
    virt: u64,
    phys: u64,
    access: Access,
    huge: bool,
) -> Result<(), &'static str> {
    let (size, last) = if huge { (HUGE_PAGE, 21) } else { (PAGE, 12) };
    assert!(virt.is_multiple_of(size) && phys.is_multiple_of(size));
    let mut current = root;
    let mut shift = 39;
    loop {
        // SAFETY: a table of the kernel's. Only this function writes them, one call
        // at a time: at boot there is nobody else, and then map_data() sees to it.
        let slot = unsafe { &mut (*table(current))[(virt >> shift) as usize % 512] };
        let last = shift == last;
        current = match entry::decode(*slot, shift == 12) {
            Entry::Absent if last => {
                // SAFETY: a live reference. Volatile, here and below: the CPU reads
                // these on its own, and the order matters to it.
                unsafe { (slot as *mut u64).write_volatile(entry::page(phys, access, huge)) }
                return Ok(());
            }
            Entry::Absent => {
                let phys = new_table().ok_or("no memory left")?;
                // The CPU must see it empty before it sees it at all, or it would
                // follow whatever the frame had in it.
                entry::publish();
                // SAFETY: as above.
                unsafe { (slot as *mut u64).write_volatile(entry::table(phys, access.is_user())) }
                phys
            }
            Entry::Table(phys) if !last => phys,
            _ => return Err("two things in the same place"),
        };
        shift -= 9;
    }
}

/// What is at `virt`, or None if nothing is.
pub fn lookup(root: u64, virt: u64) -> Option<Entry> {
    let mut current = root;
    for level in (0..4).rev() {
        // SAFETY: a table of the tree at `root`, that its owner is not changing.
        let slot = unsafe { (*table(current))[(virt >> (12 + 9 * level)) as usize % 512] };
        match entry::decode(slot, level == 0) {
            Entry::Absent => return None,
            Entry::Table(phys) => current = phys,
            page => return Some(page),
        }
    }
    None
}

/// Gives back the memory of a program, and its tables. The kernel's half stays.
pub fn free_user(root: u64) {
    fn walk(phys: u64, level: u32, entries: usize) {
        for i in 0..entries {
            // SAFETY: a table nobody is using any more, the CPU included.
            match entry::decode(unsafe { (*table(phys))[i] }, level == 1) {
                Entry::Absent => {}
                Entry::Table(next) => walk(next, level - 1, 512),
                Entry::Page { phys, .. } => pmm::free_contig(phys, 1),
            }
        }
        pmm::free_contig(phys, 1);
    }
    walk(root, 4, 256);
    // The others only repeat what is in the first.
    for i in 1..entry::ROOTS as u64 {
        pmm::free_contig(root + i * PAGE, 1);
    }
}

/// map(), for the kernel itself, which cannot do without.
fn must_map(root: u64, virt: u64, phys: u64, access: Access, huge: bool) {
    if let Err(why) = map(root, virt, phys, access, huge) {
        panic!("paging: {virt:#x}: {why}");
    }
}

/// The tables in use grow by one page at a time.
static ONE_AT_A_TIME: Lock<()> = Lock::new(());

/// Where the registers of the devices found after the boot are mapped, one after the
/// other. In the same top level entry as the stacks of the tasks: see share_kernel().
const REGISTERS: Range<u64> = 0xFFFF_C040_0000_0000..0xFFFF_C040_4000_0000;

/// Maps registers, for good. None: they are over RAM or out of reach, they are too many,
/// or there is no memory for the tables.
pub fn map_registers(phys: u64, len: u64) -> Option<*mut u8> {
    static NEXT: Lock<u64> = Lock::new(REGISTERS.start);
    let end = phys.checked_add(len).filter(|&end| len > 0 && end <= arch::phys_limit())?;
    let (first, skip) = (phys & !(PAGE - 1), phys % PAGE);
    let size = end.next_multiple_of(PAGE) - first;
    if size > REGISTERS.end - REGISTERS.start || pmm::is_taken(first, size) {
        return None;
    }
    let at = NEXT.with(|next| {
        let at = *next;
        let after = at.checked_add(size + PAGE)?; // a hole after each
        (after <= REGISTERS.end).then(|| *next = after)?;
        Some(at)
    })?;
    for offset in (0..size).step_by(PAGE as usize) {
        let access = Access::Registers;
        ONE_AT_A_TIME.with(|_| map(entry::root(), at + offset, first + offset, access, false)).ok()?;
    }
    entry::publish();
    Some((at + skip) as *mut u8)
}

/// Adds a page of data to the tables in use, where there is none.
pub fn map_data(virt: u64, phys: u64) {
    ONE_AT_A_TIME.with(|_| must_map(entry::root(), virt, phys, Access::Data, false));
    entry::publish();
}

fn overlap(a: &Range<u64>, b: &Range<u64>) -> bool {
    a.start < b.end && b.start < a.end
}

/// Builds the tables and moves to them. Once, at boot, after the PMM: `ram_end`
/// is where RAM ends.
pub fn init(ram: impl RegionMap, ram_end: u64) {
    let root = new_root().expect("paging: no memory for the page tables");
    let (text, rodata, data) = sections();
    let end = (&raw const kernel_end) as u64;

    // The image. The pages below the stacks stay out: running past the end of a
    // stack has to fault, not to overwrite whatever comes before it.
    let guards = arch::stack_guards();
    for virt in (text..end).step_by(PAGE as usize) {
        let access = match virt {
            v if guards.contains(&v) => continue,
            v if v < rodata => Access::Code,
            v if v < data => Access::ReadOnly,
            _ => Access::Data,
        };
        must_map(root, virt, image_phys(virt), access, false);
    }

    // RAM, and only RAM: the CPU may read ahead wherever memory is mapped, and
    // there are places that do not like it. The code and the constants are in
    // here too, and must not be writable by this road either.
    // ponytail: 2 MiB pages also where the CPU could do 1 GiB. Fewer TLB misses
    // with those; worth it when there is a load to measure.
    let read_only = kernel_image().start..image_phys(data);
    let regions = || ram.clone().flatten().map(|r| (r.base..r.base.saturating_add(r.len), r));
    let is_ram = |p: &Range<u64>| {
        p.end <= arch::ALWAYS_MAPPED
            || regions().any(|(at, r)| r.available && at.start <= p.start && p.end <= at.end)
                && !regions().any(|(at, r)| !r.available && overlap(&at, p))
    };
    let ram_end = ram_end.max(arch::ALWAYS_MAPPED).next_multiple_of(HUGE_PAGE);
    // Mapped further down, in their own way.
    let is_device = |p: &Range<u64>| arch::devices().into_iter().any(|d| overlap(&d, p));
    for start in (0..ram_end).step_by(HUGE_PAGE as usize) {
        let block = start..start + HUGE_PAGE;
        if is_ram(&block) && !overlap(&block, &read_only) && !is_device(&block) {
            must_map(root, DIRECT_MAP + start, start, Access::Data, true);
            continue;
        }
        if start >= arch::ALWAYS_MAPPED && !regions().any(|(at, _)| overlap(&at, &block)) {
            continue; // nothing at all in there
        }
        for phys in block.step_by(PAGE as usize).filter(|&p| {
            let page = p..p + PAGE;
            is_ram(&page) && !is_device(&page)
        }) {
            let access = if read_only.contains(&phys) { Access::ReadOnly } else { Access::Data };
            must_map(root, DIRECT_MAP + phys, phys, access, false);
        }
    }

    let mut end = ram_end;
    for device in arch::devices() {
        for phys in device.clone().step_by(PAGE as usize) {
            must_map(root, DIRECT_MAP + phys, phys, Access::Device, false);
        }
        end = end.max(device.end);
    }

    // SAFETY: the code running, its stack and its data keep their addresses.
    unsafe { entry::activate(root) }
    DIRECT_MAP_SIZE.store(end, Ordering::Relaxed);
}

/// Calls `f` for every page mapped by the tables at `root`. For the self
/// tests at boot: once there are tasks, map_data() may be changing them.
pub fn for_each_page(root: u64, mut f: impl FnMut(Entry)) {
    fn walk(phys: u64, level: u32, f: &mut dyn FnMut(Entry)) {
        for i in 0..512 {
            // SAFETY: a table in use, and nobody is changing it.
            match entry::decode(unsafe { (*table(phys))[i] }, level == 1) {
                Entry::Absent => {}
                Entry::Table(next) => walk(next, level - 1, f),
                page => f(page),
            }
        }
    }
    walk(root, 4, &mut f);
}
