// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// boot.s — image header, and the road from "MMU off" to the upper half.
//
// The header is the one of the Linux boot protocol, which QEMU, U-Boot and GRUB
// know how to load: at any 2 MiB boundary, with the physical address of the
// device tree in x0. Everything here is position independent until the jump.

// Bits of a table entry.
.set TABLE,  0x3
.set NORMAL, 0xF01                  // block, AF, inner shareable, not global
.set DEVICE, 0xC05                  // block, AF, not global, attribute 1
.set XN_HI,  0x60                   // PXN and UXN, as bits 48-63

.section .head, "ax"
.global _start
_start:
    b 1f
    .long 0
    .quad 0                         // offset from the 2 MiB boundary
    .quad image_size                // .bss included: nothing may be put there
    .quad 0xA                       // little endian, 4 KiB pages, load anywhere
    .quad 0, 0, 0
    .ascii "ARM\x64"
    .long 0

1:  msr daifset, #0xF
    mov x19, x0                     // the device tree
    adrp x20, _start                // where we really are

    mov x21, #0x0800                // SCTLR_EL1: only the bits that must be 1,
    movk x21, #0x30D0, lsl #16      // so MMU and caches off
    mrs x0, CurrentEL
    cmp x0, #(2 << 2)
    b.ne 2f

    // EL2, the hypervisor level: firmware starts us here when there is one.
    // The kernel wants EL1, with nothing trapped on the way.
    mov x0, #(1 << 31)              // EL1 is 64-bit
    msr hcr_el2, x0
    mrs x0, cnthctl_el2
    orr x0, x0, #3                  // timer and counter are EL1's to use
    msr cnthctl_el2, x0
    msr cntvoff_el2, xzr
    mov x0, #0x33FF                 // no FP trap to EL2: EL1 decides
    msr cptr_el2, x0
    msr hstr_el2, xzr
    msr vttbr_el2, xzr
    mrs x0, midr_el1
    msr vpidr_el2, x0
    mrs x0, mpidr_el1
    msr vmpidr_el2, x0
    mrs x0, id_aa64pfr0_el1
    ubfx x0, x0, #24, #4
    cbz x0, 3f                      // no GICv3 system registers
    mrs x0, S3_4_C12_C9_5           // ICC_SRE_EL2
    mov x1, #9                      // use them, and let EL1 use them
    orr x0, x0, x1
    msr S3_4_C12_C9_5, x0
    isb
    msr S3_4_C12_C11_0, xzr         // ICH_HCR_EL2: no virtual interrupts
3:  msr sctlr_el1, x21
    mov x0, #0x3C5                  // EL1, its own stack, interrupts off
    msr spsr_el2, x0
    adr x0, 2f
    msr elr_el2, x0
    eret

2:  msr sctlr_el1, x21
    isb
    msr cpacr_el1, xzr              // FP and SIMD trap: the kernel uses neither

    // Good enough to reach Rust, where mm/paging.rs builds the real ones:
    //   identity   the 2 MiB we are in: only until the jump below
    //   direct     0-512 GiB at 0xFFFF800000000000, as device memory: nobody has
    //              read the memory map yet, and device memory is never read ahead
    //   kernel     the image, at 0xFFFFFFFF80000000
    // ponytail: the image must be below 512 GiB of physical address.
    adrp x0, boot_tables
    add x1, x0, #0x7000
2:  stp xzr, xzr, [x0], #16
    cmp x0, x1
    b.lo 2b

    adrp x0, boot_tables            // identity L0, L1 and L2
    add x1, x0, #0x1000
    add x2, x0, #0x2000
    orr x6, x1, #TABLE
    str x6, [x0]
    orr x6, x2, #TABLE
    lsr x7, x20, #30
    str x6, [x1, x7, lsl #3]
    mov x8, #NORMAL
    orr x6, x20, x8
    ubfx x7, x20, #21, #9
    str x6, [x2, x7, lsl #3]

    add x1, x0, #0x3000             // L0 of the upper half
    add x2, x0, #0x4000             // direct L1
    add x4, x0, #0x5000             // kernel L1
    add x5, x0, #0x6000             // kernel L2
    orr x6, x2, #TABLE
    str x6, [x1, #(256 * 8)]
    orr x6, x4, #TABLE
    str x6, [x1, #(511 * 8)]
    orr x6, x5, #TABLE
    str x6, [x4, #(510 * 8)]

    mov x6, #DEVICE
    movk x6, #XN_HI, lsl #48
    mov x7, #(1 << 30)
    add x3, x2, #0x1000
2:  str x6, [x2], #8
    add x6, x6, x7
    cmp x2, x3
    b.lo 2b

    orr x6, x20, x8
    adrp x7, kernel_end
2:  str x6, [x5], #8
    add x6, x6, #(1 << 21)
    cmp x6, x7
    b.lo 2b

    // Written behind the back of the caches: throw away what they remember.
    dmb sy
    add x1, x0, #0x7000
    mov x2, x0
2:  dc ivac, x2
    add x2, x2, #32
    cmp x2, x1
    b.lo 2b
    dsb sy

    msr ttbr0_el1, x0
    add x1, x0, #0x3000
    msr ttbr1_el1, x1               // ASID 0: see activate() in paging.rs
    mov x1, #0x04FF                 // attribute 0 normal write-back, 1 device
    msr mair_el1, x1
    mov x1, #0x3510                 // 48-bit addresses, 4 KiB pages, tables read
    movk x1, #0xB550, lsl #16       // through the cache, ASID taken from TTBR1
    mrs x2, id_aa64mmfr0_el1
    and x2, x2, #0xF                // physical address size, 48 bits at most
    mov x3, #5
    cmp x2, x3
    csel x2, x2, x3, lo
    orr x1, x1, x2, lsl #32
    msr tcr_el1, x1
    tlbi vmalle1
    dsb nsh
    ic iallu
    dsb nsh
    isb
    mov x2, #0x1005                 // MMU, data cache, instruction cache
    orr x21, x21, x2
    msr sctlr_el1, x21
    isb
    ldr x2, =start_high
    br x2

start_high:
    // Address 0 leads nowhere from here on: a null pointer is a fault.
    orr x1, x1, #(1 << 7)           // EPD0: no walks for the lower half
    msr tcr_el1, x1
    isb
    tlbi vmalle1
    dsb nsh
    isb

    ldr x0, =bss_start              // a raw image has no .bss in it
    ldr x1, =kernel_end
2:  stp xzr, xzr, [x0], #16
    cmp x0, x1
    b.lo 2b

    ldr x0, =boot_stack_top
    mov sp, x0
    mov x0, x19
    mov x1, x20
    mov x29, xzr
    mov x30, xzr
    bl kernel_main
2:  wfi
    b 2b
    .ltorg

.section .boot.bss, "aw", @nobits
.balign 4096
boot_tables:        .skip 0x7000

// 32 KiB at a multiple of 64: bit 15 of sp is 0 as long as it is inside, and
// that is how vectors.s notices that it is not.
.section .bss.stack, "aw", @nobits
.balign 0x10000
                    .skip 0xF000
.global boot_stack_guard
boot_stack_guard:   .skip 0x1000    // left unmapped by mm/paging.rs
boot_stack:         .skip 0x8000
.global boot_stack_top
boot_stack_top:
.balign 16
overflow_stack:     .skip 0x4000
overflow_stack_top:
