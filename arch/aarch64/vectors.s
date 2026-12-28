// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// vectors.s — the 16 exception vectors, and the frame they all build.

.set FRAME, 288                     // 36 registers, see Frame in exception.rs

.macro VECTOR kind
.balign 0x80
    sub sp, sp, #FRAME
    // Is there still a stack? There is no second one to land on, as on x86, and
    // no free register to look with: x0 and sp are swapped by arithmetic.
    add sp, sp, x0
    sub x0, sp, x0                  // x0 = sp
    tbnz x0, #15, 1f
    sub x0, sp, x0                  // x0 = x0, as it was
    sub sp, sp, x0
    stp x0, x1, [sp]
    add x1, sp, #FRAME
    mov x0, #\kind
    b exception_common
1:  sub x0, sp, x0
    sub sp, sp, x0
    msr tpidrro_el0, x0
    mov x0, sp
    msr tpidr_el0, x0
    ldr x0, =overflow_stack_top
    sub sp, x0, #FRAME
    mrs x0, tpidrro_el0
    stp x0, x1, [sp]
    mrs x1, tpidr_el0
    add x1, x1, #FRAME
    mov x0, #(\kind + 16)
    b exception_common
.endm

.text
.balign 0x800
.global vectors
vectors:
    // Four sources (this level on SP_EL0, this level, a lower one in 64 and in
    // 32 bits), and for each: synchronous, IRQ, FIQ, SError.
    .set n, 0
.rept 16
    VECTOR n
    .set n, n + 1
.endr
.balign 0x80

exception_common:                   // x0 = kind, x1 = sp before the exception
    stp x2, x3, [sp, #16]
    stp x4, x5, [sp, #32]
    stp x6, x7, [sp, #48]
    stp x8, x9, [sp, #64]
    stp x10, x11, [sp, #80]
    stp x12, x13, [sp, #96]
    stp x14, x15, [sp, #112]
    stp x16, x17, [sp, #128]
    stp x18, x19, [sp, #144]
    stp x20, x21, [sp, #160]
    stp x22, x23, [sp, #176]
    stp x24, x25, [sp, #192]
    stp x26, x27, [sp, #208]
    stp x28, x29, [sp, #224]
    stp x30, x1, [sp, #240]
    mrs x2, elr_el1
    mrs x3, spsr_el1
    stp x2, x3, [sp, #256]
    mrs x2, esr_el1
    mrs x3, far_el1
    stp x2, x3, [sp, #272]
    mov x1, x0
    mov x0, sp
    bl exception_dispatch
    ldp x2, x3, [sp, #256]
    msr elr_el1, x2
    msr spsr_el1, x3
    ldp x2, x3, [sp, #16]
    ldp x4, x5, [sp, #32]
    ldp x6, x7, [sp, #48]
    ldp x8, x9, [sp, #64]
    ldp x10, x11, [sp, #80]
    ldp x12, x13, [sp, #96]
    ldp x14, x15, [sp, #112]
    ldp x16, x17, [sp, #128]
    ldp x18, x19, [sp, #144]
    ldp x20, x21, [sp, #160]
    ldp x22, x23, [sp, #176]
    ldp x24, x25, [sp, #192]
    ldp x26, x27, [sp, #208]
    ldp x28, x29, [sp, #224]
    ldr x30, [sp, #240]
    ldp x0, x1, [sp]
    add sp, sp, #FRAME
    eret
