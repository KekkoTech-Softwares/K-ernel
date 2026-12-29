// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// mod.rs — x86-64: what the rest of the kernel may ask of this machine.
//
// The `pub` items of this file are the whole interface: a second architecture
// provides the same ones. Every submodule is private, so generic code cannot
// reach a port or a descriptor even by mistake.

use alloc::format;
use alloc::string::String;
use core::arch::x86_64::{__cpuid, __cpuid_count};
use core::arch::{asm, global_asm};
use core::ops::Range;

mod acpi;
mod apic;
mod framebuffer;
mod gdt;
mod idt;
mod io;
mod keyboard;
#[path = "paging.rs"]
pub mod entry;
mod pic;
mod pit;
pub mod probe;
mod serial;
mod speculation;
mod switch;
mod tests;
mod vga;

use crate::ktest::Suite;
use crate::lock::Lock;
use crate::mm::paging::kernel_image;
use crate::mm::{Region, RegionMap};
use crate::multiboot::Info;

pub use entry::phys_limit;
pub use gdt::{boot_stack as boot_stack_top, kernel_stack, stack_guards};
pub use idt::enter_user;
pub use keyboard::{KEYMAPS, guess_keymap, keymap, set_keymap};
pub use pit::{init as timer_init, ticks as timer_ticks, wait_ms};
pub use serial::put as serial_put;
pub use switch::{prepare_stack, switch};
pub use vga::{init as screen_clear, fix as screen_fix, home as screen_home, page as screen_page, put as screen_put, set_color as screen_color};

global_asm!(include_str!("boot.s"));

pub const NAME: &str = "x86-64";
/// Work of others that is only in the image for this machine: what, licence, and why.
pub const OTHERS_WORK: &[[&str; 3]] = &[
    ["GNU Unifont", "GPL-2.0-or-later", "the letters on the screen"],
    ["GNU GRUB", "GPL-3.0-or-later", "starts the kernel, and is not part of it"],
];
/// How ELF files call this machine.
pub const ELF_MACHINE: u16 = 62;

pub const TESTS: &[Suite] = &[
    ("cpu", tests::cpu),
    ("gdt", tests::gdt),
    ("pic", tests::pic),
    ("idt", tests::idt),
    ("timer", tests::pit),
    ("keyboard", tests::keyboard),
    ("switch", switch::test),
    ("acpi", acpi::test),
];

/// boot.s maps the first 4 GiB.
pub const BOOT_MAPPED: u64 = 4 << 30;
/// Mapped even where the memory map says nothing: the screen, the interrupt
/// controllers and the firmware tables are all below here.
pub const ALWAYS_MAPPED: u64 = 4 << 30;

/// Loaded where linked, minus the base.
pub fn load_address() -> u64 {
    0
}

/// Nothing to do: every mapping goes through the caches, boot.s's included.
pub fn flush_cache(_at: *const u8, _len: u64) {}

/// What is not to be mapped as memory: a screen made of pixels.
pub fn devices() -> impl Iterator<Item = Range<u64>> {
    vga::pixels().into_iter().map(|fb| fb.range())
}

/// What was written to memory comes before what is written next to a device: here it
/// always does, as long as the compiler agrees.
pub fn device_barrier() {
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
}

pub const PCI_BUSES: u32 = 256;

/// The two ports are one conversation.
static PCI: Lock<()> = Lock::new(());

/// A register of a PCI device: `at` is bus, slot and function. All ones: nobody there.
pub fn pci_read(at: u32, register: u32) -> u32 {
    // SAFETY: the first port only chooses; reading the configuration changes nothing.
    PCI.with(|_| unsafe {
        io::outl(0xCF8, 1 << 31 | at << 8 | register & 0xFC);
        io::inl(0xCFC)
    })
}

pub fn pci_write(at: u32, register: u32, value: u32) {
    // SAFETY: as above; pci.rs knows what it writes.
    PCI.with(|_| unsafe {
        io::outl(0xCF8, 1 << 31 | at << 8 | register & 0xFC);
        io::outl(0xCFC, value);
    });
}

/// Where to put registers that nobody has placed: nowhere, the firmware did it.
pub fn pci_window() -> Range<u64> {
    0..0
}

/// What the kernel found to work with, for the boot page.
pub fn hardware() -> String {
    let screen = match vga::pixels() {
        Some(fb) => format!("{}x{} screen", fb.width, fb.height),
        None => "VGA screen".into(),
    };
    let serial = if serial::is_present() { ", serial port" } else { "" };
    let timer = if apic::is_active() { "APIC" } else { "8254" };
    format!("{screen}{serial}, {timer} timer")
}

/// What a Multiboot 2 bootloader leaves in eax. Not the header magic (0xE85250D6)
/// it looks for inside the kernel.
const BOOTLOADER_MAGIC: u64 = 0x36D7_6289;

/// Once, first thing: the console works from here on. Returns the memory map,
/// and the physical range it is in.
///
/// # Safety
/// The arguments are the ones boot.s gave to kernel_main().
pub unsafe fn init(magic: u64, mb_info: u64) -> (impl RegionMap, Range<u64>) {
    serial::init();
    // The magic is the gate on everything mb_info points to: without it that
    // address is just whatever was left in a register.
    // SAFETY: the magic is right.
    let info = (magic == BOOTLOADER_MAGIC).then(|| unsafe { Info::from_address(mb_info) });
    let info = info.flatten();
    // Before anything that may have something to say.
    let screen = info.as_ref().and_then(|(info, _)| info.framebuffer());
    // Drawing must not go over the kernel, nor over what is still to be read.
    let screen = screen.filter(|fb| {
        let mut taken = [Some(kernel_image()), info.as_ref().map(|i| i.1.clone())].into_iter().flatten();
        taken.all(|t| fb.range().end <= t.start || t.end <= fb.range().start)
    });
    vga::start(screen.filter(|fb| entry::early_map(&fb.range())));
    gdt::init();
    // The PIC before the IDT: out of reset it raises vectors 8-15, which are
    // CPU exceptions. By the time a gate exists, every line is masked and moved.
    pic::remap();
    idt::init();

    assert!(magic == BOOTLOADER_MAGIC, "not booted through Multiboot 2: magic {magic:#010x}");
    let (info, bytes) = info.expect("the bootloader left nothing readable");
    info.acpi().into_iter().for_each(acpi::init);
    // The map may not know about the screen, and nobody must be given those frames.
    let screen = devices().next().map(|r| {
        Ok(Region { base: r.start, len: r.end - r.start, available: false })
    });
    (info.memory_map().expect("the bootloader gave no memory map").chain(screen), bytes)
}

/// What the CPU calls itself.
pub fn cpu_name() -> String {
    if __cpuid(0x8000_0000).eax < 0x8000_0004 {
        return "x86-64".into();
    }
    let words = (0x8000_0002..=0x8000_0004).map(__cpuid).flat_map(|r| [r.eax, r.ebx, r.ecx, r.edx]);
    // Printable ones only: behind a hypervisor anybody may have written it.
    let name = words.flat_map(u32::to_le_bytes).filter(|c| matches!(c, b' '..=b'~'));
    name.map(char::from).collect::<String>().trim().into()
}

/// Turns the machine off, if its firmware says how. Returns if not.
pub fn power_off() {
    irq_disable();
    let _ = acpi::power_off();
}

/// Starts the machine again.
pub fn reboot() {
    irq_disable();
    keyboard::reset_cpu();
    // SAFETY: only takes time.
    (0..100_000).for_each(|_| unsafe { io::outb(0x80, 0) });
    // Nobody listened. A CPU that finds no way to report an error resets itself,
    // and without an IDT there is none.
    let nothing = [0u16; 5];
    // SAFETY: nothing runs after this.
    unsafe { asm!("lidt [{}]", "int3", in(reg) &nothing, options(noreturn)) }
}

/// Turns on what the CPU has to keep the kernel away from the memory of programs: it
/// never executes it (SMEP) nor touches it by mistake (SMAP). And programs do not get
/// to know where the kernel's tables are (UMIP). A hardware error becomes an exception
/// (MCE): without it the CPU resets, and nobody knows why.
///
/// The control registers are written whole: what the firmware left on is not ours to
/// trust. The x87, MMX and SSE registers in particular must stay closed, because no
/// task switch saves them: a program would read what another one left there.
pub fn protect() {
    // SAFETY: each closes something the kernel does not use. NT, AC and IOPL off;
    // CR0: EM, MP and NE on, TS off; CR4: PAE and nothing else; the two fast ways
    // into the kernel, sysenter and syscall, lead nowhere.
    unsafe {
        asm!("push 2", "popfq");
        asm!(
            "mov {t}, cr0", "or {t}, 0x26", "and {t}, -9", "mov cr0, {t}",
            "mov {t:e}, 0x20", "mov cr4, {t}",
            t = out(reg) _,
        );
        asm!("wrmsr", in("ecx") 0x174, in("eax") 0, in("edx") 0);
        asm!(
            "rdmsr", "and eax, -2", "wrmsr",
            in("ecx") 0xC000_0080u32, out("eax") _, out("edx") _,
        );
    }
    let (ebx, ecx) = match __cpuid(0).eax {
        7.. => (__cpuid_count(7, 0).ebx, __cpuid_count(7, 0).ecx),
        _ => (0, 0),
    };
    let bits = [
        (ebx >> 7 & 1, 20),
        (ebx >> 20 & 1, 21),
        (ecx >> 2 & 1, 11),
        (__cpuid(1).edx >> 7 & 1, 6),
    ];
    let wanted = bits.iter().fold(0u64, |all, &(has, bit)| all | (has as u64) << bit);
    // SAFETY: only what the CPU says it has; the kernel does none of those things.
    unsafe {
        asm!("mov {t}, cr4", "or {t}, {w}", "mov cr4, {t}", t = out(reg) _, w = in(reg) wanted);
    }
    speculation::init();
}

/// Whatever can be typed on. After the self tests, which want no surprises.
pub fn input_init() {
    keyboard::init();
    serial::listen();
}

// None of these three says nomem: that is what keeps the compiler from moving
// a memory access across them.
pub fn irq_enable() {
    // SAFETY: init() installed a gate for every line that can fire.
    unsafe { asm!("sti", options(nostack)) }
}

pub fn irq_disable() {
    // SAFETY: only makes the CPU deafer.
    unsafe { asm!("cli", options(nostack)) }
}

/// Are interrupts on?
pub fn irq_enabled() -> bool {
    let flags: u64;
    // SAFETY: gives back the stack slot it uses.
    unsafe { asm!("pushfq", "pop {}", out(reg) flags) }
    flags & 1 << 9 != 0
}

/// Interrupts off, and whether they were on: for irq_restore().
pub fn irq_save() -> bool {
    let flags: u64;
    // SAFETY: gives back the stack slot it uses.
    unsafe { asm!("pushfq", "pop {}", "cli", out(reg) flags) }
    flags & 1 << 9 != 0
}

pub fn irq_restore(were_on: bool) {
    if were_on {
        irq_enable();
    }
}

/// Stops the CPU until the next interrupt. With interrupts off, for good.
pub fn halt() {
    // SAFETY: touches nothing.
    unsafe { asm!("hlt", options(nostack)) }
}
