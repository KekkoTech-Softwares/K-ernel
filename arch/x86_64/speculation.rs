// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// speculation.rs — what the CPU does ahead of time, and forgets to hide.
//
// Meltdown: a program can read whatever its tables map, even where it has no right to.
// So on the CPUs that have it a program runs on tables of its own, next to the ones the
// kernel uses for it: the same lower half, and of the kernel only what is needed to get
// into it. idt.rs goes from one to the other: bit 12 of cr3 says which one is in use.
//
// Spectre, the variant about branches: a program can teach the CPU where the kernel, or
// another program, will jump. The barriers here make it forget.
//
// ponytail: every trip changes tables, and forgets all the translations. PCIDs avoid it,
// when there are programs that call the kernel often enough to notice.

use core::arch::asm;
use core::arch::x86_64::{__cpuid, __cpuid_count};
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

use super::{entry, gdt};
use crate::RacyCell;
use crate::ktest::kcheck;
use crate::mm::paging::{self, Access, DIRECT_MAP, image_phys};

const ARCH_CAPABILITIES: u32 = 0x10A;
const SPEC_CTRL: u32 = 0x48;
const PRED_CMD: u32 = 0x49;

/// Programs run on tables without the kernel. Read by idt.rs as well.
pub static SEPARATE: AtomicBool = AtomicBool::new(false);
/// The CPU has the barrier for branches.
static BARRIER: AtomicBool = AtomicBool::new(false);
/// And needs it at every entry: it does not keep the kernel's branches apart by itself.
static BARRIER_ON_ENTRY: AtomicBool = AtomicBool::new(false);

/// Where interrupts from a program push, when it is on its own tables: the real stack is
/// not mapped there. What is on it can be read by the next program, so idt.rs never puts
/// there anything but the registers of who is about to run.
#[repr(C, align(4096))]
pub struct EntryStack([u8; 4096]);
#[unsafe(link_section = ".entry.data")]
pub static ENTRY_STACK: RacyCell<EntryStack> = RacyCell::new(EntryStack([0; 4096]));

/// For verw, which clears the buffers of the CPU when it is given a valid segment.
#[unsafe(link_section = ".entry.data")]
pub static SEGMENT: RacyCell<u16> = RacyCell::new(gdt::KERNEL_DATA);

unsafe extern "C" {
    // Not variables: linker.ld gives these names an address.
    static entry_text_start: u8;
    static entry_text_end: u8;
    static entry_data_start: u8;
    static entry_data_end: u8;
}

pub fn entry_stack_top() -> u64 {
    ENTRY_STACK.get() as u64 + 4096
}

pub fn is_entry_stack(at: u64) -> bool {
    (ENTRY_STACK.get() as u64..entry_stack_top()).contains(&at)
}

fn write_msr(msr: u32, value: u32) {
    // SAFETY: only for the two above, on a CPU that says it has them.
    unsafe { asm!("wrmsr", in("ecx") msr, in("eax") value, in("edx") 0, options(nostack)) }
}

/// What the CPU says it does not suffer from, one bit each. Nothing, if it cannot say.
fn promises() -> u64 {
    let can_say = __cpuid(0).eax >= 7 && __cpuid_count(7, 0).edx & 1 << 29 != 0;
    if can_say { super::apic::read_msr(ARCH_CAPABILITIES) } else { 0 }
}

/// Looks at the CPU, and gets ready. Once, at boot: the kernel's tables are in use, and
/// there is no program yet.
pub fn init() {
    let vendor = __cpuid(0);
    let name = [vendor.ebx, vendor.edx, vendor.ecx].map(u32::to_le_bytes);
    let amd = matches!(name.as_flattened(), b"AuthenticAMD" | b"HygonGenuine");
    let features = if vendor.eax >= 7 { __cpuid_count(7, 0).edx } else { 0 };
    let promises = promises();

    let barrier = features & 1 << 26 != 0 || amd && __cpuid(0x8000_0008).ebx & 1 << 12 != 0;
    let kept_apart = features & 1 << 26 != 0 && promises & 1 << 1 != 0;
    if kept_apart {
        write_msr(SPEC_CTRL, 1); // once is enough, on these
    }
    BARRIER.store(barrier, Relaxed);
    BARRIER_ON_ENTRY.store(barrier && !kept_apart, Relaxed);

    // AMD never had it, and the others say when they no longer do.
    if !amd && promises & 1 == 0 {
        separate();
    }
}

/// Fills the half of the kernel's root that programs get, see entry::share_kernel().
fn separate() {
    let range = |start: *const u8, end: *const u8| start as u64..end as u64;
    let text = range(&raw const entry_text_start, &raw const entry_text_end);
    let data = range(&raw const entry_data_start, &raw const entry_data_end);
    let pages = text.step_by(4096).map(|at| (at, Access::Code));
    let pages = pages.chain(data.step_by(4096).map(|at| (at, Access::Data)));
    // The last page of each: nothing goes further down before leaving these tables.
    let pages = pages.chain(gdt::ist_tops().into_iter().map(|top| (top - 4096, Access::Data)));
    for (at, access) in pages {
        paging::map(entry::root() | entry::FOR_PROGRAM, at, image_phys(at), access, false)
            .expect("speculation: no tables for the way into the kernel");
    }
    SEPARATE.store(true, Relaxed);
    // SAFETY: boot: interrupts are off, and this is the stack in use.
    unsafe { gdt::set_kernel_stack(gdt::boot_stack()) }
}

/// Before running a program that is not the one that was running.
pub fn change_program() {
    if BARRIER.load(Relaxed) {
        write_msr(PRED_CMD, 1);
    }
}

/// First thing, coming from a program.
// ponytail: thousands of cycles each time, on the CPUs that need it. Compiling the kernel
// without indirect branches costs less, when rustc can do it.
pub fn enter_kernel() {
    if BARRIER_ON_ENTRY.load(Relaxed) {
        write_msr(PRED_CMD, 1);
    }
}

pub fn test() {
    static SECRET: AtomicBool = AtomicBool::new(true); // in .data
    let vendor = __cpuid(0);
    // An Intel, "Genu", that does not say it is safe.
    kcheck!(SEPARATE.load(Relaxed) || vendor.ebx != 0x756E_6547 || promises() & 1 != 0);
    if !SEPARATE.load(Relaxed) {
        return;
    }
    let root = entry::root() | 0x1000;
    let mapped = |at: u64| paging::lookup(root, at).is_some();
    // What the CPU reads by itself on its way in, and where it goes.
    kcheck!(mapped(super::idt::stub_address(0)) && mapped(super::idt::current().base));
    kcheck!(mapped(gdt::current().base) && mapped(gdt::tss()) && mapped(gdt::tss() + 103));
    kcheck!(mapped(entry_stack_top() - 1));
    kcheck!(gdt::ist_tops().iter().all(|top| mapped(top - 1)));
    // And nothing else.
    kcheck!(!mapped(test as *const () as u64) && !mapped(SECRET.as_ptr() as u64));
    kcheck!(!mapped(gdt::boot_stack() - 1) && !mapped(DIRECT_MAP + 0x10_0000));
    let mut pages = 0;
    paging::for_each_page(root, |_| pages += 1);
    kcheck!(pages == 7); // code, IDT, GDT and TSS, entry stack, three more stacks
}
