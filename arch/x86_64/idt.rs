// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// idt.rs — interrupt gates, the stubs they point to, and the dispatcher.
//
// Every vector goes through the same path: gate, 16-byte stub, isr_common,
// isr_dispatch(). The stubs exist to give all of them one frame: they push the
// vector, and a zero where the CPU pushes no error code.

use core::arch::{asm, global_asm};
use core::mem::size_of;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::gdt::{self, TablePointer};
use super::{apic, pic, pit, speculation};
use crate::task::{self, Outcome};
use crate::{RacyCell, syscall};
use crate::console::{self, Color, kprint};

/// After the exceptions and the lines of the PIC: how programs call the kernel.
pub const SYSCALL: usize = pic::VECTOR_BASE + pic::LINES;
/// The two of apic.rs.
pub const TIMER: usize = SYSCALL + 1;
pub const SPURIOUS: usize = SYSCALL + 2;
pub const STUBS: usize = SYSCALL + 3;
const EXCEPTIONS: usize = 32;
pub const STUB_SIZE: usize = 16;

/// The exceptions for which the CPU pushes an error code. Wrong by one bit, and
/// iretq pops a frame shifted by eight bytes. Used by the stubs below.
const HAS_ERROR_CODE: u32 = 1 << 8 // double fault
    | 1 << 10 // invalid TSS
    | 1 << 11 // segment not present
    | 1 << 12 // stack segment
    | 1 << 13 // general protection
    | 1 << 14 // page fault
    | 1 << 17 // alignment check
    | 1 << 21 // control protection
    | 1 << 29 // VMM communication
    | 1 << 30; // security

global_asm!(
    ".pushsection .entry.text, \"ax\"",
    ".balign {size}",
    ".global isr_stubs",
    "isr_stubs:",
    ".set vector, 0",
    ".rept {count}",
    ".balign {size}",
    ".if (({mask} >> vector) & 1) == 0",
    "push 0",
    ".endif",
    "push vector",
    "jmp isr_common",
    ".set vector, vector + 1",
    ".endr",
    "",
    "isr_common:",
    "push rax",
    // Bit 12: a program was running, on its own tables, and this is not a stack to stay
    // on. The eight values that are there move to the one of the task.
    "mov rax, cr3",
    "test eax, 0x1000",
    "jz 2f",
    "xor rax, 0x1000",
    "mov cr3, rax",
    "mov rax, rsp",
    "mov rsp, [rip + {kernel_stack}]",
    "push qword ptr [rax + 56]", "push qword ptr [rax + 48]", "push qword ptr [rax + 40]",
    "push qword ptr [rax + 32]", "push qword ptr [rax + 24]", "push qword ptr [rax + 16]",
    "push qword ptr [rax + 8]", "push qword ptr [rax]",
    "2:",
    "push rbx", "push rcx", "push rdx", "push rsi",
    "push rdi", "push rbp", "push r8",  "push r9",  "push r10",
    "push r11", "push r12", "push r13", "push r14", "push r15",
    // The interrupted code may have left DF set, and the ABI promises it clear.
    "cld",
    // AC on, it would lift the ban on touching the memory of programs (SMAP), and
    // a program can turn it on for itself.
    "pushfq",
    "and dword ptr [rsp], 0xFFFBFFFF",
    "popfq",
    "mov rdi, rsp",
    // The CPU aligned rsp to 16 before pushing; 5 + 2 + 15 slots keep it so.
    "call isr_dispatch",
    "isr_return:",
    "pop r15", "pop r14", "pop r13", "pop r12", "pop r11",
    "pop r10", "pop r9",  "pop r8",  "pop rbp", "pop rdi",
    "pop rsi", "pop rdx", "pop rcx", "pop rbx",
    "test byte ptr [rsp + 32], 3", // cs: back to the kernel, or to a program?
    "jz 4f",
    "cmp byte ptr [rip + {separate}], 0",
    "je 3f",
    // The same trip the other way. All eight, though vector and error code are of no use:
    // whatever stayed there would be of another program.
    "mov rax, rsp",
    "lea rsp, [rip + {entry_stack} + 4096]",
    "push qword ptr [rax + 56]", "push qword ptr [rax + 48]", "push qword ptr [rax + 40]",
    "push qword ptr [rax + 32]", "push qword ptr [rax + 24]", "push qword ptr [rax + 16]",
    "push qword ptr [rax + 8]", "push qword ptr [rax]",
    "mov rax, cr3",
    "or rax, 0x1000",
    "mov cr3, rax",
    "3:",
    // Clears what the kernel left in the buffers inside the CPU, where it leaks.
    "verw word ptr [rip + {segment}]",
    "4:",
    "pop rax",
    "add rsp, 16", // vector and error code
    "iretq",
    ".popsection",
    size = const STUB_SIZE,
    count = const STUBS,
    mask = const HAS_ERROR_CODE,
    kernel_stack = sym gdt::KERNEL_STACK,
    separate = sym speculation::SEPARATE,
    entry_stack = sym speculation::ENTRY_STACK,
    segment = sym speculation::SEGMENT,
);

unsafe extern "C" {
    static isr_stubs: u8;
}

pub fn stub_address(vector: usize) -> u64 {
    (&raw const isr_stubs) as u64 + (vector * STUB_SIZE) as u64
}

/// What is on the stack when isr_dispatch() runs: last pushed, first field.
#[repr(C)]
pub struct Frame {
    r15: u64, r14: u64, r13: u64, r12: u64, r11: u64,
    r10: u64, r9: u64, r8: u64, rbp: u64, rdi: u64,
    rsi: u64, rdx: u64, rcx: u64, rbx: u64, rax: u64,
    vector: u64,
    error: u64,
    // From here on, pushed by the CPU. In 64-bit mode always all five.
    rip: u64,
    cs: u64,
    rflags: u64,
    rsp: u64,
    ss: u64,
}
const _: () = assert!(size_of::<Frame>() == 22 * 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Gate {
    offset_low: u16,
    pub selector: u16,
    pub ist: u8,
    pub flags: u8,
    offset_middle: u16,
    offset_high: u32,
    zero: u32,
}
const _: () = assert!(size_of::<Gate>() == 16);

/// Present, DPL 0, interrupt gate: entering it clears IF. DPL 0 on all of them but
/// one, so ring 3 is not able to forge an exception with `int n`.
const GATE_FLAGS: u8 = 0x8E;
/// The same, open to ring 3.
const GATE_FLAGS_USER: u8 = 0xEE;

impl Gate {
    const ABSENT: Gate = Gate {
        offset_low: 0, selector: 0, ist: 0, flags: 0, offset_middle: 0, offset_high: 0, zero: 0,
    };

    fn new(target: u64, ist: u8) -> Self {
        Gate {
            offset_low: target as u16,
            selector: gdt::KERNEL_CODE,
            ist,
            flags: GATE_FLAGS,
            offset_middle: (target >> 16) as u16,
            offset_high: (target >> 32) as u32,
            zero: 0,
        }
    }

    pub fn target(&self) -> u64 {
        self.offset_low as u64 | (self.offset_middle as u64) << 16 | (self.offset_high as u64) << 32
    }
}

pub const GATES: usize = 256;
/// Vectors without a stub stay absent: using one is a #GP, not a jump to 0.
#[unsafe(link_section = ".entry.data")]
static IDT: RacyCell<[Gate; GATES]> = RacyCell::new([Gate::ABSENT; GATES]);

/// Each on a stack of its own: a double fault mostly means the current one ran
/// out, and NMI and machine check ignore cli, so they can land anywhere.
fn ist_for(vector: usize) -> u8 {
    match vector {
        2 => gdt::IST_NMI,
        8 => gdt::IST_DOUBLE_FAULT,
        18 => gdt::IST_MACHINE_CHECK,
        _ => 0,
    }
}

pub fn init() {
    // SAFETY: boot, one CPU, interrupts off. The table is complete before lidt.
    unsafe {
        let idt = &mut *IDT.get();
        for (vector, gate) in idt.iter_mut().enumerate().take(STUBS) {
            *gate = Gate::new(stub_address(vector), ist_for(vector));
            if vector == SYSCALL {
                gate.flags = GATE_FLAGS_USER;
            }
        }
        let pointer = TablePointer {
            limit: (size_of::<[Gate; GATES]>() - 1) as u16,
            base: IDT.get() as u64,
        };
        asm!("lidt [{}]", in(reg) &raw const pointer, options(nostack, preserves_flags));
    }
}

/// The table the CPU is using, asked to the CPU.
pub fn current() -> TablePointer {
    let mut p = TablePointer { limit: 0, base: 0 };
    // SAFETY: writes the 10 bytes of a TablePointer.
    unsafe { asm!("sidt [{}]", in(reg) &raw mut p, options(nostack, preserves_flags)) }
    p
}

// --- exceptions -------------------------------------------------------------

/// The one int3 the self tests fire, and what it looked like from the inside.
pub struct Breakpoint {
    /// Set right before firing it. Any other int3 is a jump into padding, or a
    /// leftover, and it is fatal like every exception.
    pub expected: AtomicBool,
    pub hits: AtomicU64,
    pub rip: AtomicU64,
    pub error: AtomicU64,
    pub handler_flags: AtomicU64,
}
pub static BREAKPOINT: Breakpoint = Breakpoint {
    expected: AtomicBool::new(false),
    hits: AtomicU64::new(0),
    rip: AtomicU64::new(0),
    error: AtomicU64::new(0),
    handler_flags: AtomicU64::new(0),
};

/// A page fault the self tests provoke on purpose. Non-zero means the next one
/// is expected, and execution goes on from there. One shot: taking it disarms it.
pub static PROBE_RESUME: AtomicU64 = AtomicU64::new(0);
pub static PROBE_ERROR: AtomicU64 = AtomicU64::new(0);

fn breakpoint(frame: &Frame) {
    let flags: u64;
    // SAFETY: reads the flags, and gives back the stack slot it used.
    unsafe { asm!("pushfq", "pop {}", out(reg) flags) }
    BREAKPOINT.handler_flags.store(flags, Ordering::Relaxed);
    BREAKPOINT.rip.store(frame.rip, Ordering::Relaxed);
    BREAKPOINT.error.store(frame.error, Ordering::Relaxed);
    BREAKPOINT.hits.fetch_add(1, Ordering::Relaxed);
}

const NAMES: [&str; EXCEPTIONS] = [
    "#DE divide error", "#DB debug", "NMI", "#BP breakpoint",
    "#OF overflow", "#BR bound range", "#UD invalid opcode", "#NM no FPU",
    "#DF double fault", "reserved", "#TS invalid TSS", "#NP segment not present",
    "#SS stack segment", "#GP general protection", "#PF page fault", "reserved",
    "#MF x87 floating point", "#AC alignment check", "#MC machine check", "#XM SIMD floating point",
    "#VE virtualisation", "#CP control protection", "reserved", "reserved",
    "reserved", "reserved", "reserved", "reserved",
    "#HV hypervisor injection", "#VC VMM communication", "#SX security", "reserved",
];

/// Prints everything the CPU knew, then stops. Nothing recovers yet, NMI
/// included: on a PC it means a memory error or a watchdog, and going on as if
/// nothing happened is the wrong answer to both.
fn fatal(f: &Frame, cr2: u64) -> ! {
    static REPORTING: AtomicBool = AtomicBool::new(false);
    if REPORTING.swap(true, Ordering::Relaxed) {
        panic!("exception {} while reporting another one", f.vector);
    }
    let name = NAMES[f.vector as usize];

    // Whatever the output was set to: the self tests use the serial port alone.
    console::last_words();
    console::set_color(Color::LightRed);
    kprint!("\n--- EXCEPTION {}: {name} ---\n", f.vector);
    kprint!("rax={:016x} rbx={:016x} rcx={:016x}\n", f.rax, f.rbx, f.rcx);
    kprint!("rdx={:016x} rsi={:016x} rdi={:016x}\n", f.rdx, f.rsi, f.rdi);
    kprint!("rbp={:016x} rsp={:016x} r8 ={:016x}\n", f.rbp, f.rsp, f.r8);
    kprint!("r9 ={:016x} r10={:016x} r11={:016x}\n", f.r9, f.r10, f.r11);
    kprint!("r12={:016x} r13={:016x} r14={:016x}\n", f.r12, f.r13, f.r14);
    kprint!("r15={:016x} rip={:016x} cr2={cr2:016x}\n", f.r15, f.rip);
    kprint!("cs={:04x} ss={:04x} rflags={:08x} error={:x}\n", f.cs, f.ss, f.rflags, f.error);
    // A page fault that finds no stack to report itself on arrives as a #DF.
    if matches!(f.vector, 8 | 14) && (gdt::stack_guards().contains(&(cr2 & !0xFFF)) || task::is_stack_guard(cr2))
    {
        panic!("kernel stack overflow at {:#x}", f.rip);
    }
    panic!("unhandled exception {} ({name}) at {:#x}", f.vector, f.rip);
}

// --- device interrupts ------------------------------------------------------

/// Runs with interrupts off: it must be short, and wait for nothing.
type Handler = fn();

static LINES: RacyCell<[Option<Handler>; pic::LINES]> = RacyCell::new([None; pic::LINES]);

/// Called by isr_common and by nothing else.
#[unsafe(no_mangle)]
extern "C" fn isr_dispatch(frame: &mut Frame) {
    // First thing: any other fault from here on would overwrite it.
    let cr2: u64;
    // SAFETY: only reads the register.
    unsafe { asm!("mov {}, cr2", out(reg) cr2, options(nomem, nostack, preserves_flags)) }

    let vector = frame.vector as usize;
    if frame.cs & 3 != 0 {
        from_user(frame, cr2);
        return;
    }
    match vector {
        // A trap: rip is already past the int3, returning goes on.
        3 if BREAKPOINT.expected.swap(false, Ordering::Relaxed) => breakpoint(frame),
        14 => match PROBE_RESUME.swap(0, Ordering::Relaxed) {
            0 => fatal(frame, cr2),
            resume => {
                PROBE_ERROR.store(frame.error, Ordering::Relaxed);
                frame.rip = resume;
                // Or a later #DF would find the address of a stack guard here,
                // and be taken for a stack overflow.
                // SAFETY: nothing reads it but the page fault path.
                unsafe { asm!("mov cr2, {}", in(reg) 0u64, options(nomem, nostack, preserves_flags)) }
            }
        },
        0..EXCEPTIONS => fatal(frame, cr2),
        _ => device(vector - pic::VECTOR_BASE),
    }
}

/// Something happened while a program was running, or it asked for something.
fn from_user(frame: &mut Frame, cr2: u64) {
    speculation::enter_kernel();
    // Still there: the program was running on the kernel's tables.
    assert!(!speculation::is_entry_stack(&raw const *frame as u64), "a program could see the kernel");
    match frame.vector as usize {
        SYSCALL => {
            super::irq_enable();
            (frame.rax, frame.rdx) = syscall::dispatch(frame.rax, frame.rdi, frame.rsi);
            super::irq_disable();
        }
        // These are about the machine, whoever was running.
        2 | 8 | 18 => fatal(frame, cr2),
        // The cause is not removed, so there is no going back to it: the program
        // ends here.
        vector @ 0..EXCEPTIONS => task::end_program(Outcome::Fault {
            what: NAMES[vector],
            at: frame.rip,
            address: (vector == 14).then_some(cr2),
        }),
        vector => device(vector - pic::VECTOR_BASE),
    }
    task::leave_kernel();
    // Arithmetic and direction flags are the program's own. The rest is not: iretq
    // would believe us on the privilege for the I/O ports.
    frame.rflags = frame.rflags & 0xCD5 | 0x202;
}

/// Starts a program, on the CPU as it would find it at the start of a function, and
/// with nothing of the kernel's in the registers.
///
/// # Safety
/// The current task is a program, its memory is in use, and nothing on this stack is
/// needed any more.
pub unsafe fn enter_user(entry: u64, stack: u64, argument: u64) -> ! {
    super::irq_disable();
    // As if it had come from there: back through the same door. The flags are a
    // constant: interrupts on and nothing else.
    let frame = Frame {
        r15: 0, r14: 0, r13: 0, r12: 0, r11: 0, r10: 0, r9: 0, r8: 0,
        rbp: 0, rdi: argument, rsi: 0, rdx: 0, rcx: 0, rbx: 0, rax: 0,
        vector: 0,
        error: 0,
        rip: entry,
        cs: gdt::USER_CODE as u64,
        rflags: 0x202,
        rsp: stack - 8, // as after a call
        ss: gdt::USER_DATA as u64,
    };
    // SAFETY: a whole frame, and per the caller nothing below it is needed.
    unsafe { asm!("mov rsp, {}", "jmp isr_return", in(reg) &raw const frame, options(noreturn)) }
}

fn device(irq: usize) {
    match irq + pic::VECTOR_BASE {
        TIMER => {
            pit::tick();
            apic::eoi();
            task::tick(); // after the line above: it may come back much later
            return;
        }
        SPURIOUS => return, // nobody was behind it, and nobody waits for an answer
        _ => {}
    }
    // Lines 7 and 15 can be reported with nobody behind them: no device to
    // serve, and pic::eoi() knows how to answer.
    if !pic::is_spurious(irq) {
        // SAFETY: irq_register() writes a line only while it is masked.
        let line = unsafe { (*LINES.get())[irq] };
        if let Some(handler) = line {
            handler();
        }
    }
    pic::eoi(irq);
    if irq == pit::IRQ {
        task::tick(); // after the line above: it may come back much later
    }
}

/// Gives a line its handler and opens it. At boot: two tasks doing it at once would
/// lose one of the changes to the mask.
pub fn irq_register(irq: usize, handler: Handler) {
    // Closed first, reopened last: the handler is in place before it can run.
    pic::mask(irq); // panics if there is no such line
    // SAFETY: the line is masked, so device() is not reading this entry.
    unsafe { (*LINES.get())[irq] = Some(handler) }
    pic::unmask(irq);
}
