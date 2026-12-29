// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// mod.rs — ARMv8-A, 64 bit: what the rest of the kernel may ask of this machine.
//
// The same `pub` items as arch/x86_64/mod.rs. The machine is described by the
// device tree the bootloader hands over, so the only thing taken for granted is
// what an ARM server has: a PL011 serial port, a GICv3 and the generic timer.

use alloc::format;
use alloc::string::String;
use core::arch::{asm, global_asm};
use core::ops::Range;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

#[path = "paging.rs"]
pub mod entry;
mod exception;
mod gic;
pub mod probe;
mod serial;
mod switch;
mod tests;
mod timer;

use crate::console::kerr;
use crate::fdt::Fdt;
use crate::ktest::Suite;
use crate::mm::RegionMap;
use crate::mm::paging::{map_registers, phys_to_virt};

pub use entry::phys_limit;
pub use exception::enter_user;
pub use serial::put as serial_put;
pub use switch::{prepare_stack, switch};
pub use timer::{init as timer_init, ticks as timer_ticks, wait_ms};

global_asm!(include_str!("boot.s"));

pub const NAME: &str = "ARMv8-A";
/// Work of others that is only in the image for this machine: what, licence, and why.
pub const OTHERS_WORK: &[[&str; 3]] = &[];
/// How ELF files call this machine.
pub const ELF_MACHINE: u16 = 183;

pub const TESTS: &[Suite] = &[
    ("cpu", tests::cpu),
    ("vectors", tests::vectors),
    ("gic", tests::gic),
    ("timer", tests::timer),
    ("switch", switch::test),
];

/// boot.s maps the first 512 GiB, as device memory.
pub const BOOT_MAPPED: u64 = 512 << 30;
/// Nothing: what is not RAM is mapped only if devices() names it.
pub const ALWAYS_MAPPED: u64 = 0;

const PAGE: u64 = 4096;

static LOAD_ADDRESS: AtomicU64 = AtomicU64::new(0);

/// Start of the registers of each device, once init() has found them.
static UART: AtomicU64 = AtomicU64::new(0);
/// Its interrupt, or 0.
static UART_LINE: AtomicU32 = AtomicU32::new(0);
static DISTRIBUTOR: AtomicU64 = AtomicU64::new(0);
static REDISTRIBUTOR: AtomicU64 = AtomicU64::new(0);

/// The instruction that reaches the firmware, or 0.
static PSCI: AtomicU32 = AtomicU32::new(0);
const HVC: u32 = 1;
const SMC: u32 = 2;

unsafe extern "C" {
    static boot_stack_guard: u8;
    #[link_name = "boot_stack_top"]
    static BOOT_STACK_TOP: u8;
}

pub fn boot_stack_top() -> u64 {
    (&raw const BOOT_STACK_TOP) as u64
}

/// The page below each of the kernel's stacks.
pub fn stack_guards() -> [u64; 1] {
    [(&raw const boot_stack_guard) as u64]
}

/// Where the bootloader put the image.
pub fn load_address() -> u64 {
    LOAD_ADDRESS.load(Ordering::Relaxed)
}

/// To call on memory that is reached through the tables of boot.s, before using
/// it. They go around the caches, where the firmware may have left newer data, or
/// older data to be written back over ours. Once out, nothing gets in again until
/// paging::init(): no other mapping reaches that memory.
pub fn flush_cache(at: *const u8, len: u64) {
    // ponytail: 32 bytes at a time, the smallest line there is around. Ask
    // CTR_EL0 if it ever shows in the boot time.
    for line in (at as u64 & !31..at as u64 + len).step_by(32) {
        // SAFETY: cleaning loses nothing.
        unsafe { asm!("dc civac, {}", in(reg) line, options(nostack, preserves_flags)) }
    }
    // SAFETY: a barrier.
    unsafe { asm!("dsb sy", options(nostack, preserves_flags)) }
}

/// What was written to memory comes before what is written next to a device.
pub fn device_barrier() {
    // SAFETY: a barrier.
    unsafe { asm!("dsb sy", options(nostack, preserves_flags)) }
}

/// The first one: see pci::scan().
pub const PCI_BUSES: u32 = 1;
const PCI_BUS_SIZE: u64 = 1 << 20;

/// Where the PCI devices say what they are, or 0; and where their registers can go.
static PCI: AtomicU64 = AtomicU64::new(0);
static PCI_WINDOW: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

fn pci_register(at: u32, register: u32) -> Option<*mut u32> {
    static MAPPED: AtomicU64 = AtomicU64::new(0);
    let phys = PCI.load(Ordering::Relaxed);
    let offset = (at << 12 | register & 0xFFC) as u64;
    if phys == 0 || offset >= PCI_BUS_SIZE {
        return None;
    }
    if MAPPED.load(Ordering::Relaxed) == 0 {
        MAPPED.store(map_registers(phys, PCI_BUS_SIZE)? as u64, Ordering::Relaxed);
    }
    Some((MAPPED.load(Ordering::Relaxed) + offset) as *mut u32)
}

/// A register of a PCI device: `at` is bus, slot and function. All ones: nobody there.
pub fn pci_read(at: u32, register: u32) -> u32 {
    // SAFETY: mapped, and reading the configuration changes nothing.
    pci_register(at, register).map_or(u32::MAX, |r| unsafe { r.read_volatile() })
}

pub fn pci_write(at: u32, register: u32, value: u32) {
    if let Some(r) = pci_register(at, register) {
        // SAFETY: as above; pci.rs knows what it writes.
        unsafe { r.write_volatile(value) }
    }
}

/// Where to put registers that nobody has placed.
pub fn pci_window() -> Range<u64> {
    let [start, end] = &PCI_WINDOW;
    start.load(Ordering::Relaxed)..end.load(Ordering::Relaxed)
}

pub fn devices() -> [Range<u64>; 3] {
    let at = |base: &AtomicU64, size| {
        let base = base.load(Ordering::Relaxed);
        base..base + size
    };
    [at(&UART, PAGE), at(&DISTRIBUTOR, 0x1_0000), at(&REDISTRIBUTOR, gic::REDISTRIBUTOR_SIZE)]
}

/// No screen: there is no such thing every ARM machine has.
pub fn screen_put(_c: char) {}
pub fn screen_clear() {}
pub fn screen_fix() {}
pub fn screen_home() {}
pub fn screen_page(_open: bool) {}
pub fn screen_color(_color: u8) {}

/// No keyboard either: whoever is behind the serial port sends characters.
pub const KEYMAPS: &[&str] = &[];
pub fn keymap() -> Option<usize> {
    None
}
pub fn set_keymap(_keymap: usize) {}
pub fn guess_keymap() -> Option<usize> {
    None
}

/// What the CPU says of itself: who made it, and which one it is.
pub fn hardware() -> String {
    "PL011 serial port, GICv3, generic timer".into()
}

pub fn cpu_name() -> String {
    let midr: u64;
    // SAFETY: only reads the register.
    unsafe { asm!("mrs {}, midr_el1", out(reg) midr, options(nomem, nostack)) }
    let maker = match midr >> 24 & 0xFF {
        0x41 => "Arm",
        0x61 => "Apple",
        _ => "unknown maker",
    };
    format!("ARMv8-A, {maker}, part {:#05x} (id {midr:#010x})", midr >> 4 & 0xFFF)
}

/// Asks the firmware (PSCI) for something that ends us. Returns if it was refused,
/// or if there is nobody to ask.
fn ask_firmware(what: u64) {
    // SAFETY: the device tree says who answers this call, and nobody comes back
    // from it unless it was refused. If the tree lies this is a fault, and a panic:
    // the machine was on its way out anyway. x0 to x17 are the callee's.
    unsafe {
        match PSCI.load(Ordering::Relaxed) {
            HVC => asm!("hvc #0", inout("x0") what => _, clobber_abi("C")),
            SMC => asm!("smc #0", inout("x0") what => _, clobber_abi("C")),
            _ => {}
        }
    }
}

/// Turns the machine off. Returns if there is no way.
pub fn power_off() {
    irq_disable();
    ask_firmware(0x8400_0008); // SYSTEM_OFF
}

/// Starts the machine again. Returns if there is no way.
pub fn reboot() {
    ask_firmware(0x8400_0009); // SYSTEM_RESET
}

/// Once, first thing: the console works from here on, and whatever goes wrong
/// before it does so in silence. Returns the memory map, and the physical range
/// it is in.
///
/// # Safety
/// The arguments are the ones boot.s gave to kernel_main().
pub unsafe fn init(device_tree: u64, load_address: u64) -> (impl RegionMap, Range<u64>) {
    exception::init();
    LOAD_ADDRESS.store(load_address, Ordering::Relaxed);

    let at = phys_to_virt(device_tree, 2 << 20).expect("device tree out of reach");
    flush_cache(at, 2 << 20);
    // SAFETY: from the bootloader; the first 512 GiB are mapped.
    let (tree, size) = unsafe { Fdt::from_ptr(at) }.expect("no device tree");

    // The registers must sit on a page of their own, or mapping them would map
    // something else too.
    let registers = |name: &str, index: usize, len: u64| {
        let range = tree.device(name).and_then(|n| n.regs().nth(index)).and_then(Result::ok);
        range.filter(|r| r.start.is_multiple_of(PAGE) && r.end - r.start >= len).map(|r| r.start)
    };
    let mapped = |phys: u64, len| phys_to_virt(phys, len).expect("device out of reach").cast();

    let uart = registers("arm,pl011", 0, PAGE).expect("no PL011 serial port");
    UART.store(uart, Ordering::Relaxed);
    // SAFETY: mapped as device memory by boot.s, and then by paging::init().
    unsafe { serial::init(mapped(uart, PAGE)) };

    let psci = match tree.device("arm,psci-0.2").and_then(|n| n.method()) {
        Some(b"hvc") => HVC,
        Some(b"smc") => SMC,
        _ => 0,
    };
    PSCI.store(psci, Ordering::Relaxed);

    let line = tree.device("arm,pl011").and_then(|n| n.gic_interrupt()).filter(|&l| l >= 32);
    UART_LINE.store(line.unwrap_or(0), Ordering::Relaxed);

    if let Some(node) = tree.device("pci-host-ecam-generic")
        && let Some(ecam) = registers("pci-host-ecam-generic", 0, PCI_BUS_SIZE)
        && let Some(window) = node.pci_window()
    {
        PCI.store(ecam, Ordering::Relaxed);
        PCI_WINDOW[0].store(window.start, Ordering::Relaxed);
        PCI_WINDOW[1].store(window.end, Ordering::Relaxed);
    }

    let distributor = registers("arm,gic-v3", 0, 0x1_0000).expect("no GICv3");
    let redistributor =
        registers("arm,gic-v3", 1, gic::REDISTRIBUTOR_SIZE).expect("no GICv3 redistributor");
    DISTRIBUTOR.store(distributor, Ordering::Relaxed);
    REDISTRIBUTOR.store(redistributor, Ordering::Relaxed);
    // SAFETY: as above.
    unsafe {
        gic::init(
            mapped(distributor, 0x1_0000),
            mapped(redistributor, gic::REDISTRIBUTOR_SIZE),
        );
    }

    (tree.regions(), device_tree..device_tree + size as u64)
}

/// Closes to programs what they have no business with, and turns on what the CPU has to
/// keep the kernel from touching their memory by mistake (PAN).
pub fn protect() {
    let (memory, debug): (u64, u64);
    // SAFETY: the lower half is empty from here on, and the kernel is not in it. The
    // rest only takes something away from programs: caches, timers, counters.
    unsafe {
        entry::enter(None);
        asm!(
            "mrs {t}, tcr_el1", "bic {t}, {t}, #(1 << 7)", "msr tcr_el1, {t}", "isb",
            // UCI, SPAN, nTWE, nTWI, UCT, DZE, UMA. SPAN off: PAN on at every exception.
            "mrs {t}, sctlr_el1", "bic {t}, {t}, {no}", "msr sctlr_el1, {t}",
            "msr cntkctl_el1, xzr",
            "isb",
            "mrs {m}, id_aa64mmfr1_el1",
            "mrs {d}, id_aa64dfr0_el1",
            t = out(reg) _,
            m = out(reg) memory,
            d = out(reg) debug,
            no = in(reg) 1u64 << 26 | 1 << 23 | 1 << 18 | 1 << 16 | 1 << 15 | 1 << 14 | 1 << 9,
        );
        if memory >> 20 & 0xF != 0 {
            asm!(".inst 0xD500419F"); // msr pan, #1
        }
        // The debug channel, and what the firmware left in a register they can read.
        asm!("msr mdscr_el1, {}", "msr tpidrro_el0, xzr", in(reg) 1u64 << 12);
        let processor: u64;
        asm!("mrs {}, id_aa64pfr0_el1", out(reg) processor);
        if processor >> 44 & 0xF != 0 {
            asm!("msr S3_3_C13_C2_3, xzr"); // AMUSERENR_EL0: activity counters
        }
        if !matches!(debug >> 8 & 0xF, 0 | 0xF) {
            asm!("msr pmuserenr_el0, xzr");
        }
    }
}

/// Whatever can be typed on: here, the serial port. After the self tests, which
/// want no surprises.
pub fn input_init() {
    if gic::enable_shared(UART_LINE.load(Ordering::Relaxed)) {
        serial::listen();
    } else {
        kerr!("the serial port has no interrupt: output only\n");
    }
}

// None of these says nomem: that is what keeps the compiler from moving a memory
// access across them.
pub fn irq_enable() {
    // SAFETY: init() installed the vectors. SError too: an error of the hardware
    // is better known than ignored.
    unsafe { asm!("msr daifclr, #6", options(nostack)) }
}

pub fn irq_disable() {
    // SAFETY: only makes the CPU deafer.
    unsafe { asm!("msr daifset, #2", options(nostack)) }
}

/// The stack an exception from user mode would land on: the one in use.
pub fn kernel_stack() -> u64 {
    let sp: u64;
    // SAFETY: only reads the register.
    unsafe { asm!("mov {}, sp", out(reg) sp, options(nomem, nostack)) }
    sp
}

/// Are interrupts on?
pub fn irq_enabled() -> bool {
    let daif: u64;
    // SAFETY: only reads the register.
    unsafe { asm!("mrs {}, daif", out(reg) daif, options(nostack)) }
    daif & 1 << 7 == 0
}

/// Interrupts off, and whether they were on: for irq_restore().
pub fn irq_save() -> bool {
    let daif: u64;
    // SAFETY: as irq_disable().
    unsafe { asm!("mrs {}, daif", "msr daifset, #2", out(reg) daif, options(nostack)) }
    daif & 1 << 7 == 0
}

pub fn irq_restore(were_on: bool) {
    if were_on {
        irq_enable();
    }
}

/// Stops the CPU until the next interrupt. With interrupts off it can also wake
/// up for nothing: callers loop.
pub fn halt() {
    // SAFETY: touches nothing.
    unsafe { asm!("dsb sy", "wfi", options(nostack)) }
}
