// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// tests.rs — boot self tests of the machine layer. They ask the hardware what
// it holds, not the kernel what it meant to write. Layouts are not here: a
// struct of the wrong size does not compile.
//
// They run with interrupts off, except for the few instructions around the one
// they take on purpose: their own int3.

use core::arch::asm;
use core::sync::atomic::{AtomicU8, Ordering::Relaxed};

use super::gdt::{self, Tss};
use super::idt::{self, Gate};
use super::{DIRECT_MAP, paging, pic, pit};
use crate::ktest::kcheck;
use crate::mm::pmm;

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

    let pml4 = (DIRECT_MAP + read_register!("cr3")) as *const u64;
    // SAFETY: cr3 points to the live table, and the direct map reaches it.
    let entry = |i| unsafe { pml4.add(i).read_volatile() };
    kcheck!(entry(0) == 0); // the null pointer leads nowhere
    kcheck!(entry(511) & 1 == 1 && entry(511) >> 63 == 0);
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
        g.flags == 0x8E // present, DPL 0, clears IF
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
    pic::mask(pit::IRQ);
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
    pic::unmask(pit::IRQ);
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

    kcheck!(pit::ticks() == 0); // interrupts are still off
    // Open means irq_register() ran: nothing else opens a line.
    kcheck!(pic::masks() & 1 << pit::IRQ == 0);
}

/// Runs one instruction that touches `$addr`. The error code of the page fault
/// it causes, or None if it went through.
macro_rules! fault {
    ($insn:literal, $addr:expr) => {{
        // SAFETY: if it faults, isr_dispatch() resumes at 3; if it does not, a
        // write puts back the byte it read and a call lands on a ret.
        unsafe {
            asm!(
                "lea {tmp}, [rip + 3f]",
                "mov [{resume}], {tmp}",
                "mov {sp}, rsp",
                $insn,
                "3:",
                "mov rsp, {sp}", // a call that faults has already pushed
                tmp = out(reg) _,
                sp = out(reg) _,
                resume = in(reg) idt::PROBE_RESUME.as_ptr(),
                addr = in(reg) $addr,
                out("al") _,
            );
        }
        // Still armed: nothing happened.
        let armed = idt::PROBE_RESUME.swap(0, Relaxed) != 0;
        (!armed).then(|| idt::PROBE_ERROR.load(Relaxed))
    }};
}

fn read(addr: u64) -> Option<u64> {
    fault!("mov al, [{addr}]", addr)
}
fn write(addr: u64) -> Option<u64> {
    fault!("mov al, [{addr}]\nmov [{addr}], al", addr)
}
/// There must be a `ret` at `addr`.
fn execute(addr: u64) -> Option<u64> {
    fault!("call {addr}", addr)
}

pub fn paging() {
    static RET: AtomicU8 = AtomicU8::new(0xC3); // in .data
    // Error codes: 1 = the page is there and forbids it, 2 = write, 0x10 =
    // instruction fetch.
    let (text, rodata, data) = paging::sections();
    let direct = |virt: u64| virt - 0xFFFF_FFFF_8000_0000 + 0xFFFF_8000_0000_0000;

    kcheck!(read(text).is_none() && write(text) == Some(3));
    kcheck!(read(rodata).is_none() && write(rodata) == Some(3));
    kcheck!(write(data).is_none());
    kcheck!(execute(RET.as_ptr() as u64) == Some(0x11));
    // The same bytes, from the other side.
    kcheck!(read(direct(text)).is_none() && write(direct(text)) == Some(3));
    kcheck!(write(direct(data - 1)) == Some(3) && write(direct(data)).is_none());
    kcheck!(execute(direct(RET.as_ptr() as u64)) == Some(0x11));

    kcheck!(read(0) == Some(0));
    kcheck!(read(0xFFFF_FFFF_8010_0000) == Some(0)); // the boot code is gone
    let guards = gdt::stack_guards();
    kcheck!(guards.iter().all(|&g| read(g) == Some(0) && write(g + 4096).is_none()));
    kcheck!(guards.iter().all(|&g| g % 4096 == 0));

    // Everything there is, in case the addresses above were lucky ones.
    let (mut pages, mut bad) = (0, 0);
    paging::for_each_page(|entry| {
        pages += 1;
        let write_and_execute = entry & 1 << 1 != 0 && entry & 1 << 63 == 0;
        let user = entry & 1 << 2 != 0;
        bad += (write_and_execute || user) as u32;
    });
    kcheck!(pages >= 2048 && bad == 0);

    // RAM above 4 GiB, where there is any: aligned to 4 GiB, and 0 is not free.
    if let Some(high) = pmm::alloc_contig(1, 1 << 20) {
        kcheck!(high >= 1 << 32);
        kcheck!(super::phys_to_virt(high, 4096).is_some_and(|p| write(p as u64).is_none()));
        pmm::free_contig(high, 1);
    }
}
