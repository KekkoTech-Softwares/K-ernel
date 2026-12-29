// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// tests.rs — boot self tests of the machine layer. They ask the hardware what
// it holds, not the kernel what it meant to write. Layouts are not here: a
// struct of the wrong size does not compile.
//
// They run with interrupts off, except for the few instructions around the one
// they take on purpose: their own int3.

use alloc::string::String;
use core::arch::asm;
use core::sync::atomic::Ordering::Relaxed;

use super::gdt::{self, Tss};
use super::idt::{self, Gate};
use super::keyboard::Decoder;
use super::{apic, framebuffer, pic, pit, probe, speculation, vga};
use crate::ktest::kcheck;
use crate::mm::paging::{DIRECT_MAP, Fault};

macro_rules! read_register {
    ($name:literal) => {{
        let value: u64;
        // SAFETY: only reads the register.
        unsafe { asm!(concat!("mov {}, ", $name), out(reg) value, options(nomem, nostack)) }
        value
    }};
}

pub fn cpu() {
    let (low, _high): (u32, u32);
    // SAFETY: 0xC0000080 is EFER, which exists on every 64-bit CPU.
    unsafe { asm!("rdmsr", in("ecx") 0xC000_0080u32, out("eax") low, out("edx") _high) }
    kcheck!(low & 1 << 10 != 0); // LMA: long mode is active, not just enabled
    kcheck!(low & 1 << 11 != 0); // NXE
    kcheck!(read_register!("cr0") & 1 << 16 != 0); // WP
    kcheck!(read_register!("cr4") & 1 << 5 != 0); // PAE
    let has_mce = core::arch::x86_64::__cpuid(1).edx & 0x80 != 0;
    kcheck!((read_register!("cr4") & 0x40 != 0) == has_mce);

    let pml4 = (DIRECT_MAP + read_register!("cr3")) as *const u64;
    // SAFETY: cr3 points to the live table, and the direct map reaches it.
    let entry = |i| unsafe { pml4.add(i).read_volatile() };
    kcheck!(entry(0) == 0); // the null pointer leads nowhere
    kcheck!(entry(511) & 1 == 1 && entry(511) >> 63 == 0);
    speculation::test();
    // The boot code is no longer mapped next to the rest of the image.
    kcheck!(probe::read(0xFFFF_FFFF_8010_0000) == Some(Fault::Missing));
}

pub fn gdt() {
    kcheck!(read_register!("cs") as u16 == gdt::KERNEL_CODE);
    kcheck!(read_register!("ds") as u16 == gdt::KERNEL_DATA);
    kcheck!(read_register!("ss") as u16 == gdt::KERNEL_DATA);
    let tr: u64;
    // SAFETY: only reads the register.
    unsafe { asm!("str {}", out(reg) tr, options(nomem, nostack)) }
    kcheck!(tr as u16 == gdt::TSS_SELECTOR);

    let table = gdt::current();
    let (limit, base) = (table.limit, table.base);
    kcheck!(limit == 7 * 8 - 1);
    if limit != 7 * 8 - 1 {
        return; // then base is not to be trusted either
    }
    // SAFETY: the table the CPU is using, within its limit.
    let slot = |i| unsafe { (base as *const u64).add(i).read() };
    // Written out by hand, not taken from gdt.rs. Bit 40 is "accessed": the CPU
    // sets it when it feels like it.
    let expected = [
        0,
        0x00AF_9A00_0000_FFFF, // ring 0 code
        0x00CF_9200_0000_FFFF, // ring 0 data
        0x00CF_F200_0000_FFFF, // ring 3 data
        0x00AF_FA00_0000_FFFF, // ring 3 code
    ];
    kcheck!((0..5).all(|i| slot(i) & !(1 << 40) == expected[i]));
    let (low, high) = (slot(5), slot(6));
    kcheck!(low >> 40 & 0xFF == 0x8B); // the CPU turned 0x89 into "busy"
    kcheck!(low & 0xFFFF == 103);

    // The TSS found the way the CPU finds it: putting its base back together.
    let tss = low >> 16 & 0xFF_FFFF | (low >> 56) << 24 | high << 32;
    // SAFETY: present, and of the length just checked.
    let tss = unsafe { &*(tss as *const Tss) };
    let (rsp, ist, iomap) = (tss.rsp, tss.ist, tss.iomap_base);
    kcheck!(rsp[0] != 0 && rsp[0].is_multiple_of(16));
    kcheck!(ist[..3].iter().all(|&s| s != 0 && s.is_multiple_of(16)));
    kcheck!(ist[0] != ist[1] && ist[1] != ist[2]);
    kcheck!(iomap == 104);
}

pub fn pic() {
    const FREE_MASTER: usize = 5;
    const FREE_SLAVE: usize = 11;
    let saved = pic::masks();

    kcheck!(pic::in_service() == 0); // a bit stuck here is a line gone mute
    kcheck!(pic::is_spurious(7) && pic::is_spurious(15));
    kcheck!(!pic::is_spurious(0));
    // Lines nobody asked for are closed.
    kcheck!(saved & 1 << FREE_MASTER != 0 && saved & 1 << FREE_SLAVE != 0);

    // One line at a time, the other fifteen untouched.
    pic::unmask(FREE_MASTER);
    kcheck!(pic::masks() == saved & !(1 << FREE_MASTER));
    pic::mask(FREE_MASTER);
    kcheck!(pic::masks() == saved);

    // A slave line brings the cascade along.
    pic::unmask(FREE_SLAVE);
    kcheck!(pic::masks() == saved & !(1 << FREE_SLAVE | 1 << pic::CASCADE));
    pic::mask(FREE_SLAVE);
    if saved & 1 << pic::CASCADE != 0 {
        pic::mask(pic::CASCADE);
    }
    kcheck!(pic::masks() == saved);
}

pub fn idt() {
    let table = idt::current();
    let (limit, base) = (table.limit, table.base);
    let size = idt::GATES * size_of::<Gate>();
    kcheck!(limit as usize == size - 1);
    if limit as usize != size - 1 {
        return;
    }
    // SAFETY: the table the CPU is using, within its limit; nobody writes it.
    let gates = unsafe { core::slice::from_raw_parts(base as *const Gate, idt::GATES) };
    let (used, unused) = gates.split_at(idt::STUBS);

    // Literals on purpose: compared with the constants of idt.rs, a wrong
    // constant would agree with itself.
    let gates_ok = used.iter().enumerate().all(|(v, g)| {
        let ist = match v {
            8 => 1,  // double fault
            2 => 2,  // NMI
            18 => 3, // machine check
            _ => 0,
        };
        // Present, clears IF, DPL 0 but for the one that programs call.
        g.flags == if v == 48 { 0xEE } else { 0x8E }
            && g.selector == 0x08
            && g.ist == ist
            && g.target() == idt::stub_address(v)
    });
    kcheck!(gates_ok);
    kcheck!(unused.iter().all(|g| g.flags & 0x80 == 0));

    // Read as machine code: 6A n is "push n". Each stub pushes its own vector,
    // after a zero only where the CPU gives no error code.
    let stubs_ok = (0..idt::STUBS).all(|v| {
        // SAFETY: STUB_SIZE bytes of code, mapped and readable.
        let code = unsafe { *(idt::stub_address(v) as *const [u8; idt::STUB_SIZE]) };
        let has_error = matches!(v, 8 | 10..=14 | 17 | 21 | 29 | 30); // Intel SDM, AMD APM
        if has_error {
            code[..2] == [0x6A, v as u8]
        } else {
            code[..4] == [0x6A, 0, 0x6A, v as u8]
        }
    });
    kcheck!(stubs_ok);
    if !(gates_ok && stubs_ok) {
        return; // the next one would take the machine down with it
    }

    // The whole path, there and back, with DF and IF set on the way in and a
    // value in every register that must come out as it went in. The only open
    // line is closed meanwhile: IF is under test, not the timer.
    let bp = &idt::BREAKPOINT;
    pit::hold(true);
    bp.expected.store(true, Relaxed);
    let before = bp.hits.load(Relaxed);
    let (after, intact): (u64, u64);
    // SAFETY: int3 returns to the next instruction. DF is cleared before any
    // compiled code runs again; rbx and rbp are restored by hand.
    unsafe {
        asm!(
            "push rbx", "push rbp",
            "mov rax, 1", "mov rbx, 2", "mov rcx, 3", "mov rdx, 4", "mov rsi, 5",
            "mov rdi, 6", "mov rbp, 7", "mov r8, 8", "mov r9, 9", "mov r10, 10",
            "mov r11, 11", "mov r12, 12", "mov r13, 13", "mov r14, 14", "mov r15, 15",
            "std",
            "sti",
            "int3",
            "2:",
            "cli",
            "cld",
            // Each register weighs differently: a swap changes the sum.
            "lea rax, [rax + rbx * 2]", "lea rax, [rax + rcx * 4]", "lea rax, [rax + rdx * 8]",
            "imul rsi, rsi, 16", "add rax, rsi", "imul rdi, rdi, 32", "add rax, rdi",
            "imul rbp, rbp, 64", "add rax, rbp", "imul r8, r8, 128", "add rax, r8",
            "imul r9, r9, 256", "add rax, r9", "imul r10, r10, 512", "add rax, r10",
            "imul r11, r11, 1024", "add rax, r11", "imul r12, r12, 2048", "add rax, r12",
            "imul r13, r13, 4096", "add rax, r13", "imul r14, r14, 8192", "add rax, r14",
            "imul r15, r15, 16384", "add rax, r15",
            "lea rcx, [rip + 2b]",
            "pop rbp", "pop rbx",
            out("rax") intact, out("rcx") after,
            out("rdx") _, out("rsi") _, out("rdi") _, out("r8") _, out("r9") _, out("r10") _,
            out("r11") _, out("r12") _, out("r13") _, out("r14") _, out("r15") _,
        );
    }
    pit::hold(false);
    kcheck!(bp.hits.load(Relaxed) == before + 1);
    kcheck!(bp.rip.load(Relaxed) == after);
    kcheck!(bp.error.load(Relaxed) == 0); // the zero the stub made up
    kcheck!(bp.handler_flags.load(Relaxed) & 1 << 10 == 0); // DF, cleared by cld
    kcheck!(bp.handler_flags.load(Relaxed) & 1 << 9 == 0); // IF, by the gate
    kcheck!(intact == (0..15).map(|i| (i + 1) << i).sum::<u64>());
}

pub fn pit() {
    kcheck!(pit::divisor(100) == 11931); // 1193182 / 100, worked out by hand
    kcheck!(pit::divisor(pit::MAX_HZ) == 1193);
    kcheck!(pit::divisor(pit::MIN_HZ) == 0xFFFF);
    // The floor is where it is claimed to be, seen from both sides.
    kcheck!(pit::divisor(pit::HARDWARE_MIN_HZ) < 0xFFFF);
    kcheck!(pit::divisor(pit::HARDWARE_MIN_HZ - 1) == 0xFFFF);
    kcheck!((pit::MIN_HZ..=pit::MAX_HZ).all(|hz| pit::divisor(hz) != 0));

    // Interrupts are still off, but for a tick that was already on its way when idt()
    // let them in for a moment.
    kcheck!(pit::ticks() <= 1);
    // Open, and only one of the two: with both, time would run twice as fast.
    let old = pic::masks() & 1 << pit::IRQ == 0;
    // Vector 49, and again at each end.
    let new = apic::is_active() && apic::read(apic::TIMER) & 0x3_00FF == 0x2_0031;
    kcheck!(old != new);
    kcheck!(!apic::is_active() || apic::read(0x350) & 0x1_0700 == 0x700); // the 8259s pass
}

pub fn keyboard() {
    let typed_on = |keymap, codes: &[u8]| {
        let mut decoder = Decoder::new();
        decoder.keymap = keymap;
        codes.iter().filter_map(|&code| decoder.feed(code)).collect::<String>()
    };
    let typed = |codes: &[u8]| typed_on(0, codes);
    kcheck!(typed(&[0x1E, 0x9E, 0x30, 0x39, 0x1C]) == "ab \n");
    // Shift, either one, until it is released.
    kcheck!(typed(&[0x2A, 0x1E, 0x02, 0xAA, 0x1E]) == "A!a");
    kcheck!(typed(&[0x2A, 0x36, 0xAA, 0x1E, 0xB6, 0x1E]) == "Aa");
    // Caps Lock: letters only, and shift turns it round.
    kcheck!(typed(&[0x3A, 0xBA, 0x1E, 0x02, 0x2A, 0x1E, 0x02]) == "A1a!");
    // Arrows are not the digits they share a code with, and most write nothing.
    kcheck!(typed(&[0xE0, 0x48, 0xE0, 0xC8, 0x48, 0xE0, 0x50, 0xE0, 0x4B]) == "\u{F700}8\u{F701}");
    // The shift some keys pretend to press, and the keypad's slash.
    kcheck!(typed(&[0xE0, 0x2A, 0x1E, 0xE0, 0x35]) == "a/");
    // Pause, then a letter.
    kcheck!(typed(&[0xE1, 0x1D, 0x45, 0xE1, 0x9D, 0xC5, 0x1E]) == "a");
    // Italian: the - and the / change places with others, but not on the keypad.
    kcheck!(typed_on(1, &[0x35, 0x0C, 0x2A, 0x08, 0x0C, 0xAA, 0xE0, 0x35, 0x4A]) == "-'/?/-");
    kcheck!(typed_on(1, &[0x1A, 0x28, 0x27, 0x2B, 0x0D, 0x2A, 0x1A]) == "\u{E8}\u{E0}\u{F2}\u{F9}\u{EC}\u{E9}");
    // AltGr, with Shift too, until it is released. On its own it writes nothing.
    kcheck!(typed_on(1, &[0xE0, 0x38, 0x27, 0x28, 0x1E, 0x2A, 0x1A, 0xE0, 0xB8, 0xAA, 0x1E]) == "@#{a");
    kcheck!(typed(&[0x56, 0x0C, 0x35]) == "\\-/");

    kcheck!(typed(&[0x1D, 0x2E, 0x1E, 0x9D, 0x2E]) == "\x03c");

    let guess = |codes: &[u8]| {
        let mut decoder = Decoder::new();
        for &code in codes {
            decoder.feed(code);
        }
        decoder.guess
    };
    kcheck!(guess(&[0x0C]) == Some(0) && guess(&[0x35]) == Some(1));
    // The keypad has them in the same place on both; a release is not an answer.
    kcheck!(guess(&[0x4A, 0xE0, 0x35, 0x8C, 0xB5, 0x1E]).is_none());

    // What can be typed can be shown.
    kcheck!(crate::input::EXTRA.chars().chain("─│┌┐└┘┬┴█▀▄░".chars()).all(|c| vga::glyph(c) != b'?'));
    let shown = ('!'..='~').chain(crate::input::EXTRA.chars()).chain("─│┌┐└┘┬┴█▀▄░".chars());
    kcheck!(shown.into_iter().all(|c| framebuffer::has_glyph(vga::glyph(c))));

    // Every byte, in every state: no key is outside the tables.
    for keymap in 0..2 {
        let mut decoder = Decoder::new();
        decoder.keymap = keymap;
        let codes = (0..=0xFFFFu32).map(|i| (i * 167 >> 3) as u8);
        kcheck!(codes.filter(|&code| decoder.feed(code).is_some()).count() > 0);
    }
}
