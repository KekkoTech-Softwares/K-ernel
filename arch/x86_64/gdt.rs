// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// gdt.rs — segment descriptors and the task state segment.
//
// In 64-bit mode base and limit are ignored: what is left of a segment is the
// privilege level and the L bit. The TSS switches no tasks any more, it only
// holds stack pointers: the one for entering ring 0, and the seven of the IST.

use core::arch::asm;
use core::mem::{offset_of, size_of};
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::speculation;
use crate::RacyCell;

pub const KERNEL_CODE: u16 = 0x08;
pub const KERNEL_DATA: u16 = 0x10;
/// With the privilege level they ask for, 3.
pub const USER_DATA: u16 = 0x18 | 3;
pub const USER_CODE: u16 = 0x20 | 3;
/// RPL 0: ltr does not compare it with the DPL, and VMX will demand it.
pub const TSS_SELECTOR: u16 = 0x28;

/// Slots of the interrupt stack table, numbered as an IDT gate wants them (0
/// means "keep the current stack"). These three can strike when the current
/// stack is the very thing that is broken, or in the middle of anything.
pub const IST_DOUBLE_FAULT: u8 = 1;
pub const IST_NMI: u8 = 2;
pub const IST_MACHINE_CHECK: u8 = 3;
const IST_STACKS: usize = 3;
const IST_STACK_SIZE: usize = 16 * 1024;

#[repr(C, packed)]
pub struct Tss {
    reserved0: u32,
    pub rsp: [u64; 3],
    reserved1: u64,
    pub ist: [u64; 7],
    reserved2: u64,
    reserved3: u16,
    pub iomap_base: u16,
}

// The CPU reads iomap_base at offset 102 whatever this struct says. When the
// 32-bit version had it elsewhere, everything booted, and ring 3 would have
// been given the I/O ports. Now a wrong layout does not compile.
const _: () = assert!(size_of::<Tss>() == 104 && offset_of!(Tss, iomap_base) == 102);

/// Null, ring 0 code and data, ring 3 data and code, then the TSS, which takes
/// two slots. User data comes before user code because sysret computes both
/// selectors from a single base, in that order.
const ENTRIES: usize = 7;
#[unsafe(link_section = ".entry.data")]
static GDT: RacyCell<[u64; ENTRIES]> = RacyCell::new([
    0,
    0x00AF_9A00_0000_FFFF, // present, DPL 0, code, L = 1
    0x00CF_9200_0000_FFFF, // present, DPL 0, data, writable
    0x00CF_F200_0000_FFFF, // same, DPL 3
    0x00AF_FA00_0000_FFFF, // code, DPL 3, L = 1
    0,
    0,
]);

#[unsafe(link_section = ".entry.data")]
static TSS: RacyCell<Tss> = RacyCell::new(Tss {
    reserved0: 0,
    rsp: [0; 3],
    reserved1: 0,
    ist: [0; 7],
    reserved2: 0,
    reserved3: 0,
    // Past the end of the segment: no permission bitmap, no ports for ring 3.
    iomap_base: size_of::<Tss>() as u16,
});

/// The guard is the page a stack that is too deep runs into: paging.rs leaves
/// it unmapped.
#[repr(C, align(4096))]
struct Stack {
    guard: [u8; 4096],
    body: [u8; IST_STACK_SIZE],
}
const _: () = assert!(size_of::<Stack>() == 4096 + IST_STACK_SIZE);
static STACKS: RacyCell<[Stack; IST_STACKS]> =
    RacyCell::new([const { Stack { guard: [0; 4096], body: [0; IST_STACK_SIZE] } }; IST_STACKS]);

/// The page below each of the kernel's stacks.
pub fn stack_guards() -> [u64; 1 + IST_STACKS] {
    let ist = STACKS.get() as u64;
    let size = size_of::<Stack>() as u64;
    [(&raw const boot_stack_guard) as u64, ist, ist + size, ist + 2 * size]
}

/// Where each of the three starts.
pub fn ist_tops() -> [u64; IST_STACKS] {
    core::array::from_fn(|i| STACKS.get() as u64 + ((i + 1) * size_of::<Stack>()) as u64)
}

pub fn tss() -> u64 {
    TSS.get() as u64
}

/// What lgdt, lidt, sgdt and sidt read and write.
#[repr(C, packed)]
pub struct TablePointer {
    pub limit: u16,
    pub base: u64,
}
const _: () = assert!(size_of::<TablePointer>() == 10);

unsafe extern "C" {
    static boot_stack_top: u8;
    static boot_stack_guard: u8;
}

pub fn boot_stack() -> u64 {
    (&raw const boot_stack_top) as u64
}

/// The stack of the task that is running. idt.rs moves there by itself, when the CPU
/// cannot: see speculation.rs.
pub static KERNEL_STACK: AtomicU64 = AtomicU64::new(0);

/// Where the kernel starts pushing when an interrupt takes the CPU out of ring 3: the
/// stack of the task that is running, or two of them would share one.
///
/// # Safety
/// Interrupts are off.
pub unsafe fn set_kernel_stack(top: u64) {
    KERNEL_STACK.store(top, Relaxed);
    let first = if speculation::SEPARATE.load(Relaxed) { speculation::entry_stack_top() } else { top };
    // SAFETY: a field of a packed struct, that the CPU reads only on its way in.
    unsafe { (&raw mut (*TSS.get()).rsp[0]).write_unaligned(first) }
}

/// The stack an exception from user mode would land on.
pub fn kernel_stack() -> u64 {
    KERNEL_STACK.load(Relaxed)
}

pub fn init() {
    // SAFETY: boot, one CPU, interrupts off: nobody else looks at the tables.
    // The descriptors are valid before the instructions that load them.
    unsafe {
        set_kernel_stack(boot_stack());
        let tss = &mut *TSS.get();
        for (i, top) in ist_tops().into_iter().enumerate() {
            tss.ist[i] = top; // they grow down
        }

        let base = TSS.get() as u64;
        let limit = size_of::<Tss>() as u64 - 1;
        let gdt = &mut *GDT.get();
        // 0x89: present, DPL 0, available 64-bit TSS. The base is scattered
        // over four places, the last one being the whole second slot.
        gdt[5] = limit
            | (base & 0xFF_FFFF) << 16
            | 0x89 << 40
            | (base >> 24 & 0xFF) << 56;
        gdt[6] = base >> 32;

        let pointer = TablePointer {
            limit: (size_of::<[u64; ENTRIES]>() - 1) as u16,
            base: GDT.get() as u64,
        };
        asm!(
            "lgdt [{pointer}]",
            // cs has no mov: a far return is what reloads it.
            "push {code}",
            "lea {tmp}, [rip + 2f]",
            "push {tmp}",
            "retfq",
            "2:",
            "mov ds, {data:e}",
            "mov es, {data:e}",
            "mov ss, {data:e}",
            "ltr {tss:x}",
            // Multiboot leaves the LDTR undefined.
            "lldt {null:x}",
            pointer = in(reg) &raw const pointer,
            code = const KERNEL_CODE,
            tmp = out(reg) _, // not lateout: the inputs below are read after it is written
            data = in(reg) KERNEL_DATA as u32,
            tss = in(reg) TSS_SELECTOR,
            null = in(reg) 0u16,
        );
    }
}

/// The table the CPU is using, asked to the CPU.
pub fn current() -> TablePointer {
    let mut p = TablePointer { limit: 0, base: 0 };
    // SAFETY: writes 10 bytes, the size asserted above.
    unsafe { asm!("sgdt [{}]", in(reg) &raw mut p, options(nostack, preserves_flags)) }
    p
}
